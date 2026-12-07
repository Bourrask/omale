//! `Module::nav` enriches nav entries with metadata and child pages. The
//! manifest carries the extra keys only when declared: modules without
//! `nav()` keep the plain entry shape. A child is gated like any nav entry
//! and locked whenever its module or parent is.

use crate::support::{paid, UI};
use std::collections::{BTreeMap, BTreeSet};

use omale::{
    DevAuthenticator, Frontend, Grant, GrantSubject, Host, Module, Nav, NavBadge, NavEntry, Open,
    Requirements, SubjectId, UiSurface,
};
use omale_conformance::optional_wiring::{Paid, Payments};

const USER_NAV: &[NavEntry] = &[
    NavEntry {
        label: "Desk",
        path: "/ui/desk",
    },
    NavEntry {
        label: "Help",
        path: "/ui/help",
    },
];

const OPERATOR_NAV: &[NavEntry] = &[NavEntry {
    label: "Desk",
    path: "/ui/desk",
}];

/// A desk with sub-pages on both surfaces; `reports` is paid, `revenue`
/// needs a producer of `Paid`, `export` is gated through `nav_requires`.
struct Desk;

impl Module for Desk {
    type Config = ();
    fn name(&self) -> &'static str {
        "desk"
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(UiSurface {
                assets: &UI,
                entry: "src/main.ts",
                nav: USER_NAV,
            }),
            operator: Some(UiSurface {
                assets: &UI,
                entry: "src/main.ts",
                nav: OPERATOR_NAV,
            }),
            shared: &[],
        })
    }
    fn nav(&self) -> Vec<Nav> {
        vec![
            Nav::user("/ui/desk")
                .icon("inbox")
                .label("fr", "Bureau")
                .section("team")
                .badge("/badges/desk")
                .child(
                    Nav::page("Tasks", "/ui/desk/tasks")
                        .label("fr", "Tâches")
                        .icon("list-todo")
                        .badge("/badges/tasks"),
                )
                .child(Nav::page("Reports", "/ui/desk/reports").requires(paid("reports")))
                .child(Nav::page("Export", "/ui/desk/export"))
                .child(
                    Nav::page("Revenue", "/ui/desk/revenue")
                        .requires(Requirements::none().requires_producer::<Paid>()),
                ),
            Nav::operator("/ui/desk")
                .icon("inbox")
                .section("operations")
                .child(Nav::page("Queue", "/ui/desk/queue").label("fr", "File")),
        ]
    }
    fn nav_requires(&self) -> Vec<(&'static str, Requirements)> {
        vec![("/ui/desk/export", paid("export"))]
    }
}

/// A whole module behind a feature: its children follow it.
struct Vault;

impl Module for Vault {
    type Config = ();
    fn name(&self) -> &'static str {
        "vault"
    }
    fn requires(&self) -> Requirements {
        paid("vault")
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(UiSurface {
                assets: &UI,
                entry: "src/main.ts",
                nav: &[NavEntry {
                    label: "Vault",
                    path: "/ui/vault",
                }],
            }),
            operator: None,
            shared: &[],
        })
    }
    fn nav(&self) -> Vec<Nav> {
        vec![Nav::user("/ui/vault").child(Nav::page("Keys", "/ui/vault/keys"))]
    }
}

/// Declares no `nav()`.
struct Plain;

impl Module for Plain {
    type Config = ();
    fn name(&self) -> &'static str {
        "plain"
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(UiSurface {
                assets: &UI,
                entry: "src/main.ts",
                nav: &[NavEntry {
                    label: "Plain",
                    path: "/ui/plain",
                }],
            }),
            operator: None,
            shared: &[],
        })
    }
}

fn grant(subject: &str, features: &[&str]) -> Grant {
    Grant {
        subject: GrantSubject::Subject(SubjectId(subject.into())),
        features: features
            .iter()
            .map(|f| f.to_string())
            .collect::<BTreeSet<_>>(),
        limits: BTreeMap::new(),
        valid_until: None,
        source: "billing".to_string(),
    }
}

fn host() -> Host {
    Host::new()
        .module(Desk)
        .module(Vault)
        .module(Plain)
        .module(omale::testing::StandIn("billing"))
        .authorities(["billing"])
        .authenticator(DevAuthenticator::default())
}

/// erin holds reports + export + vault; dave holds nothing.
async fn spawn(host: Host<omale::Gated>) -> anyhow::Result<omale::testing::TestApp> {
    let app = omale::testing::spawn(host).await?;
    app.deliver("billing", &grant("erin", &["reports", "export", "vault"]))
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

fn entry<'a>(doc: &'a serde_json::Value, id: &str, path: &str) -> &'a serde_json::Value {
    module(doc, id)["ui"]["nav"]
        .as_array()
        .unwrap_or_else(|| panic!("{id} nav: {doc}"))
        .iter()
        .find(|n| n["path"] == path)
        .unwrap_or_else(|| panic!("{id} {path}: {doc}"))
}

/// path → state of an entry's children.
fn children(entry: &serde_json::Value) -> BTreeMap<String, String> {
    entry["children"]
        .as_array()
        .unwrap_or_else(|| panic!("children: {entry}"))
        .iter()
        .map(|c| {
            (
                c["path"].as_str().unwrap().to_string(),
                c["state"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[tokio::test]
async fn manifest_carries_the_rich_nav() -> anyhow::Result<()> {
    let app = spawn(host().entitlement(Open)).await?;
    let (s, doc) = app.req("GET", "/manifest.json", Some("erin"), None).await?;
    assert_eq!(s, 200, "{doc}");

    let desk = entry(&doc, "desk", "/ui/desk");
    assert_eq!(desk["label"], "Desk");
    assert_eq!(desk["labels"], serde_json::json!({ "fr": "Bureau" }));
    assert_eq!(desk["icon"], "inbox");
    assert_eq!(desk["section"], "team");
    assert_eq!(
        desk["badge"], "/desk/badges/desk",
        "absolute, under the mount"
    );
    let tasks = &desk["children"][0];
    assert_eq!(tasks["path"], "/ui/desk/tasks");
    assert_eq!(tasks["label"], "Tasks");
    assert_eq!(tasks["labels"]["fr"], "Tâches");
    assert_eq!(tasks["icon"], "list-todo");
    assert_eq!(tasks["badge"], "/desk/badges/tasks");
    assert_eq!(tasks["feature"], serde_json::Value::Null);
    assert_eq!(tasks["state"], "enabled");
    assert_eq!(desk["children"][1]["feature"], "reports");
    assert_eq!(desk["children"][2]["feature"], "export", "nav_requires");
    assert_eq!(
        children(desk).keys().collect::<Vec<_>>(),
        ["/ui/desk/export", "/ui/desk/reports", "/ui/desk/tasks"],
        "unwired child left out (no producer of Paid): {doc}"
    );

    // Entries without metadata carry no extra keys at all.
    for (id, path) in [("desk", "/ui/help"), ("plain", "/ui/plain")] {
        let e = entry(&doc, id, path).as_object().unwrap();
        let keys: BTreeSet<&str> = e.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            BTreeSet::from(["label", "path", "feature", "state"]),
            "{id} {path}: {doc}"
        );
    }

    let (s, doc) = app
        .operator_req("GET", "/manifest.json", Some("erin"), None)
        .await?;
    assert_eq!(s, 200, "{doc}");
    let desk = entry(&doc, "desk", "/ui/desk");
    assert_eq!(desk["section"], "operations");
    assert_eq!(desk["children"][0]["labels"]["fr"], "File");
    assert_eq!(children(desk).len(), 1, "{doc}");
    Ok(())
}

#[tokio::test]
async fn a_child_is_gated_like_a_nav_entry() -> anyhow::Result<()> {
    let app = spawn(host().entitlement(Open)).await?;
    let get = |who: &'static str| {
        let app = &app;
        async move {
            let (s, doc) = app
                .req("GET", "/manifest.json", Some(who), None)
                .await
                .expect("manifest");
            assert_eq!(s, 200, "{who}: {doc}");
            doc
        }
    };
    let dave = get("dave").await;
    let desk = children(entry(&dave, "desk", "/ui/desk"));
    assert_eq!(desk["/ui/desk/tasks"], "enabled");
    assert_eq!(desk["/ui/desk/reports"], "locked", "own requirement");
    assert_eq!(desk["/ui/desk/export"], "locked", "nav_requires");
    let vault = entry(&dave, "vault", "/ui/vault");
    assert_eq!(vault["state"], "locked");
    assert_eq!(
        children(vault)["/ui/vault/keys"],
        "locked",
        "locked module ⇒ locked children"
    );

    let erin = get("erin").await;
    let desk = children(entry(&erin, "desk", "/ui/desk"));
    assert!(desk.values().all(|s| s == "enabled"), "{erin}");
    assert_eq!(
        children(entry(&erin, "vault", "/ui/vault"))["/ui/vault/keys"],
        "enabled"
    );

    let op = [("x-debug-subject", "root"), ("x-debug-operator", "true")];
    let (_, doc) = app.req_headers("GET", "/manifest.json", &op, None).await?;
    let desk = children(entry(&doc, "desk", "/ui/desk"));
    assert!(desk.values().all(|s| s == "enabled"), "operator: {doc}");
    Ok(())
}

#[tokio::test]
async fn a_wired_child_is_listed() -> anyhow::Result<()> {
    let app = spawn(host().module(Payments).entitlement(Open)).await?;
    let (_, doc) = app.req("GET", "/manifest.json", Some("erin"), None).await?;
    assert!(
        children(entry(&doc, "desk", "/ui/desk")).contains_key("/ui/desk/revenue"),
        "{doc}"
    );
    Ok(())
}

#[test]
fn a_badge_serializes_count_and_tone() {
    assert_eq!(
        serde_json::to_value(NavBadge::count(3)).unwrap(),
        serde_json::json!({ "count": 3, "tone": "neutral" })
    );
    assert_eq!(
        serde_json::to_value(NavBadge::count(2).tone(omale::BadgeTone::Danger)).unwrap(),
        serde_json::json!({ "count": 2, "tone": "danger" })
    );
    assert_eq!(
        serde_json::to_value(NavBadge::none()).unwrap(),
        serde_json::json!({ "count": null, "tone": "neutral" })
    );
}

async fn boot_error(nav: Vec<Nav>, nav_requires: Vec<(&'static str, Requirements)>) -> String {
    struct Bad(Vec<Nav>, Vec<(&'static str, Requirements)>);
    impl Module for Bad {
        type Config = ();
        fn name(&self) -> &'static str {
            "bad"
        }
        fn frontend(&self) -> Option<Frontend> {
            Desk.frontend()
        }
        fn nav(&self) -> Vec<Nav> {
            self.0.clone()
        }
        fn nav_requires(&self) -> Vec<(&'static str, Requirements)> {
            self.1.clone()
        }
    }
    let host = Host::new()
        .module(Bad(nav, nav_requires))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open);
    omale::testing::spawn(host)
        .await
        .err()
        .expect("boot must fail")
        .to_string()
}

#[tokio::test]
async fn malformed_nav_declarations_fail_boot() {
    type Case = (Vec<Nav>, Vec<(&'static str, Requirements)>, &'static str);
    let cases: Vec<Case> = vec![
        (vec![Nav::user("/ui/nowhere")], vec![], "/ui/nowhere"),
        (vec![Nav::operator("/ui/help")], vec![], "/ui/help"),
        (vec![Nav::user("/ui/desk").icon("Inbox")], vec![], "Inbox"),
        (vec![Nav::user("/ui/desk").section("Team")], vec![], "Team"),
        (
            vec![Nav::user("/ui/desk").label("French", "Bureau")],
            vec![],
            "French",
        ),
        (vec![Nav::user("/ui/desk").badge("badge")], vec![], "badge"),
        (
            vec![Nav::user("/ui/desk"), Nav::user("/ui/desk")],
            vec![],
            "/ui/desk",
        ),
        (
            vec![Nav::user("/ui/desk").child(Nav::page("Help", "/ui/help"))],
            vec![],
            "/ui/help",
        ),
        (
            vec![Nav::user("/ui/desk")
                .child(Nav::page("A", "/ui/desk/a").child(Nav::page("B", "/ui/desk/a/b")))],
            vec![],
            "/ui/desk/a",
        ),
        (
            vec![Nav::user("/ui/desk").child(Nav::page("A", "/ui/desk/a").section("x"))],
            vec![],
            "/ui/desk/a",
        ),
        (
            vec![Nav::user("/ui/desk").child(Nav::page("", "/ui/desk/a"))],
            vec![],
            "/ui/desk/a",
        ),
        (vec![Nav::page("Loose", "/ui/loose")], vec![], "/ui/loose"),
        (
            vec![Nav::user("/ui/desk").child(Nav::page("A", "/ui/desk/a").requires(paid("a")))],
            vec![("/ui/desk/a", paid("a"))],
            "/ui/desk/a",
        ),
    ];
    for (nav, reqs, needle) in cases {
        let err = boot_error(nav, reqs).await;
        assert!(err.contains(needle), "expected '{needle}' in: {err}");
    }
}
