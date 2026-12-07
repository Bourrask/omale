//! Two modules each expose a DTO named `Widget`: a silent overwrite in the
//! merged OpenAPI document would describe one module's shape as the other's.

use omale::{DevAuthenticator, Host, Open};
use omale_conformance::{widgets_a::WidgetsA, widgets_b::WidgetsB};

#[tokio::test]
async fn same_named_dtos_get_distinct_openapi_components() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(WidgetsA)
            .module(WidgetsB)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;

    let (status, doc) = app.req("GET", "/openapi.json", None, None).await?;
    assert_eq!(status, 200);

    let schemas = doc["components"]["schemas"]
        .as_object()
        .unwrap_or_else(|| panic!("no components.schemas in {doc}"));
    let widget_names: Vec<&String> = schemas.keys().filter(|k| k.starts_with("Widget")).collect();
    assert_eq!(
        widget_names.len(),
        2,
        "both Widget types documented, disambiguated: {widget_names:?}"
    );

    // And they are genuinely the two different shapes, not one duplicated.
    let bodies: Vec<String> = widget_names
        .iter()
        .map(|k| schemas[k.as_str()]["properties"].to_string())
        .collect();
    assert!(
        bodies.iter().any(|b| b.contains("grams")) && bodies.iter().any(|b| b.contains("label")),
        "each component keeps its own shape: {bodies:?}"
    );
    Ok(())
}
