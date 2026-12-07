//! Widgets let a shell compose one page from several modules. Each is listed
//! on its own surface's listener only and gated like a route: its module's
//! gate first, then its own requirement. Malformed declarations fail the boot.

use crate::support::{grant, paid, UI};
use std::collections::BTreeMap;

use omale::{
    get, ApiRouter, AppCtx, DevAuthenticator, Frontend, GrantSubject, Host, MembershipChanged,
    Module, ModuleCtx, NavEntry, Open, OrgId, Requirements, Role, SubjectId, UiSurface, Widget,
};

fn surface() -> UiSurface {
    UiSurface {
        assets: &UI,
        entry: "src/main.ts",
        nav: &[NavEntry {
            label: "Plans",
            path: "/ui/plans",
        }],
    }
}

/// Billing-shaped: a free plan card, a paid usage widget, an operator widget.
struct Plans;

impl Module for Plans {
    type Config = ();
    fn name(&self) -> &'static str {
        "plans"
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(ApiRouter::new().api_route("/card", get(|| async { "card" })))
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(surface()),
            operator: Some(surface()),
            shared: &[],
        })
    }
    fn widgets(&self) -> Vec<Widget> {
        vec![
            Widget::user("plan-card"),
            Widget::user("usage").requires(paid("reports")),
            Widget::operator("org-subscription"),
        ]
    }
}

/// A module-level gate: every widget follows it.
struct Premium;

impl Module for Premium {
    type Config = ();
    fn name(&self) -> &'static str {
        "premium"
    }
    fn requires(&self) -> Requirements {
        paid("premium")
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(surface()),
            operator: None,
            shared: &[],
        })
    }
    fn widgets(&self) -> Vec<Widget> {
        vec![Widget::user("teaser")]
    }
}

/// A surface and no widgets: no `widgets` key.
struct Bare;

impl Module for Bare {
    type Config = ();
    fn name(&self) -> &'static str {
        "bare"
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(surface()),
            operator: None,
            shared: &[],
        })
    }
}

/// acme holds `reports`; alice is an acme member; erin holds `reports` and
/// `premium` herself; dave holds nothing.
async fn spawn() -> anyhow::Result<omale::testing::TestApp> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Plans)
            .module(Premium)
            .module(Bare)
            .module(omale::testing::StandIn("dir"))
            .directory("dir")
            .module(omale::testing::StandIn("billing"))
            .authorities(["billing"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    app.deliver(
        "dir",
        &MembershipChanged {
            subject: SubjectId("alice".into()),
            org: OrgId("acme".into()),
            role: Some(Role("member".into())),
        },
    )
    .await?;
    app.deliver(
        "billing",
        &grant(GrantSubject::Org(OrgId("acme".into())), &["reports"]),
    )
    .await?;
    app.deliver(
        "billing",
        &grant(
            GrantSubject::Subject(SubjectId("erin".into())),
            &["reports", "premium"],
        ),
    )
    .await?;
    Ok(app)
}

fn module<'a>(doc: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    doc["modules"]
        .as_array()
        .expect("modules")
        .iter()
        .find(|m| m["id"] == id)
        .unwrap_or_else(|| panic!("{id} listed: {doc}"))
}

/// name → (feature, state) for one module's widgets.
fn widgets(
    doc: &serde_json::Value,
    id: &str,
) -> BTreeMap<String, (serde_json::Value, serde_json::Value)> {
    module(doc, id)["ui"]["widgets"]
        .as_array()
        .unwrap_or_else(|| panic!("{id} widgets: {doc}"))
        .iter()
        .map(|w| {
            (
                w["name"].as_str().unwrap().to_string(),
                (w["feature"].clone(), w["state"].clone()),
            )
        })
        .collect()
}

fn st(feature: Option<&str>, state: &str) -> (serde_json::Value, serde_json::Value) {
    (
        feature.map_or(serde_json::Value::Null, Into::into),
        state.into(),
    )
}

#[tokio::test]
async fn manifest_lists_widgets_per_surface() -> anyhow::Result<()> {
    let app = spawn().await?;
    let (s, doc) = app.req("GET", "/manifest.json", Some("erin"), None).await?;
    assert_eq!(s, 200, "{doc}");
    let plans = widgets(&doc, "plans");
    assert_eq!(
        plans.keys().collect::<Vec<_>>(),
        ["plan-card", "usage"],
        "user widgets only on the app listener: {doc}"
    );
    assert_eq!(plans["plan-card"], st(None, "enabled"));
    assert_eq!(plans["usage"], st(Some("reports"), "enabled"));
    assert!(
        module(&doc, "bare")["ui"].get("widgets").is_none(),
        "no widgets, no key: {doc}"
    );

    let (s, doc) = app
        .operator_req("GET", "/manifest.json", Some("erin"), None)
        .await?;
    assert_eq!(s, 200, "{doc}");
    let plans = widgets(&doc, "plans");
    assert_eq!(
        plans.keys().collect::<Vec<_>>(),
        ["org-subscription"],
        "operator widgets only on the operator listener: {doc}"
    );
    Ok(())
}

#[tokio::test]
async fn widget_state_follows_module_and_own_gate() -> anyhow::Result<()> {
    let app = spawn().await?;
    let get = |who: &'static str, q: &'static str| {
        let app = &app;
        async move {
            let (s, doc) = app
                .req("GET", &format!("/manifest.json{q}"), Some(who), None)
                .await
                .expect("manifest");
            assert_eq!(s, 200, "{who}{q}: {doc}");
            doc
        }
    };

    // dave: nothing held — the paid widget and the premium module lock.
    let doc = get("dave", "").await;
    let plans = widgets(&doc, "plans");
    assert_eq!(plans["plan-card"], st(None, "enabled"));
    assert_eq!(plans["usage"], st(Some("reports"), "locked"));
    assert_eq!(module(&doc, "premium")["ui"]["state"], "locked");
    assert_eq!(
        widgets(&doc, "premium")["teaser"],
        st(None, "locked"),
        "a locked module locks every widget"
    );

    // erin holds both features herself.
    let doc = get("erin", "").await;
    assert_eq!(widgets(&doc, "plans")["usage"].1, "enabled");
    assert_eq!(widgets(&doc, "premium")["teaser"].1, "enabled");

    // alice: through her acme membership, and in acme's context.
    let doc = get("alice", "").await;
    assert_eq!(widgets(&doc, "plans")["usage"].1, "enabled", "acme member");
    let doc = get("alice", "?org=acme").await;
    assert_eq!(widgets(&doc, "plans")["usage"].1, "enabled", "?org=acme");

    let op = [("x-debug-subject", "root"), ("x-debug-operator", "true")];
    let (_, doc) = app.req_headers("GET", "/manifest.json", &op, None).await?;
    assert_eq!(widgets(&doc, "plans")["usage"].1, "enabled");
    assert_eq!(widgets(&doc, "premium")["teaser"].1, "enabled");
    Ok(())
}

async fn boot_error(widgets: Vec<Widget>, user: bool) -> String {
    struct Bad(Vec<Widget>, bool);
    impl Module for Bad {
        type Config = ();
        fn name(&self) -> &'static str {
            "bad"
        }
        fn frontend(&self) -> Option<Frontend> {
            Some(Frontend {
                user: self.1.then(surface),
                operator: None,
                shared: &[],
            })
        }
        fn widgets(&self) -> Vec<Widget> {
            self.0.clone()
        }
    }
    let host = Host::new()
        .module(Bad(widgets, user))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open);
    omale::testing::spawn(host)
        .await
        .err()
        .expect("boot must fail")
        .to_string()
}

#[tokio::test]
async fn malformed_widget_declarations_fail_boot() {
    let err = boot_error(vec![Widget::operator("panel")], true).await;
    assert!(err.contains("no operator UI surface"), "{err}");
    let err = boot_error(vec![Widget::user("card")], false).await;
    assert!(err.contains("no user UI surface"), "{err}");
    let err = boot_error(vec![Widget::user("Plan Card")], true).await;
    assert!(err.contains("kebab-case"), "{err}");
    let err = boot_error(vec![Widget::user("card"), Widget::user("card")], true).await;
    assert!(err.contains("twice"), "{err}");
}
