//! A boot surface is loaded by the shell at startup, for instrumentation that
//! runs on every page: the manifest marks it on its own listener only, and an
//! undeclared or duplicated boot surface fails the boot.

use crate::support::UI;
use omale::{DevAuthenticator, Frontend, Host, Module, Open, SurfaceKind, UiSurface};

fn surface() -> UiSurface {
    UiSurface {
        assets: &UI,
        entry: "src/main.ts",
        nav: &[],
    }
}

/// Instrumentation booted on the app listener only.
struct Beacon(Vec<SurfaceKind>, bool);

impl Module for Beacon {
    type Config = ();
    fn name(&self) -> &'static str {
        "beacon"
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(surface()),
            operator: self.1.then(surface),
            shared: &[],
        })
    }
    fn boot_surfaces(&self) -> Vec<SurfaceKind> {
        self.0.clone()
    }
}

struct Pages;

impl Module for Pages {
    type Config = ();
    fn name(&self) -> &'static str {
        "pages"
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(surface()),
            operator: Some(surface()),
            shared: &[],
        })
    }
}

fn host(beacon: Beacon) -> Host<omale::Gated> {
    Host::new()
        .module(beacon)
        .module(Pages)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn ui<'a>(manifest: &'a serde_json::Value, module: &str) -> &'a serde_json::Value {
    let m = manifest["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == module)
        .unwrap_or_else(|| panic!("module {module} in {manifest}"));
    &m["ui"]
}

#[tokio::test]
async fn the_manifest_marks_boot_surfaces_on_their_listener_only() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host(Beacon(vec![SurfaceKind::User], true))).await?;

    let (status, manifest) = app
        .req("GET", "/manifest.json", Some("alice"), None)
        .await?;
    assert_eq!(status, 200, "{manifest}");
    assert_eq!(ui(&manifest, "beacon")["boot"], true);
    assert!(ui(&manifest, "pages").get("boot").is_none(), "{manifest}");

    let (status, operator) = app
        .operator_req("GET", "/manifest.json", Some("root"), None)
        .await?;
    assert_eq!(status, 200, "{operator}");
    assert!(ui(&operator, "beacon").get("boot").is_none(), "{operator}");
    Ok(())
}

#[tokio::test]
async fn booting_an_undeclared_or_repeated_surface_fails_the_boot() {
    let undeclared = omale::testing::spawn(host(Beacon(vec![SurfaceKind::Operator], false))).await;
    let err = undeclared
        .err()
        .expect("an undeclared boot surface fails")
        .to_string();
    assert!(
        err.contains("(Module::boot_surfaces) but declares no operator UI"),
        "{err}"
    );

    let twice = omale::testing::spawn(host(Beacon(
        vec![SurfaceKind::User, SurfaceKind::User],
        false,
    )))
    .await;
    let err = twice
        .err()
        .expect("a repeated boot surface fails")
        .to_string();
    assert!(err.contains("twice in Module::boot_surfaces"), "{err}");
}
