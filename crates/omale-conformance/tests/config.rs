//! Config delivery: each module's section resolves from layered sources and
//! a bad section fails the boot. Its own binary: these tests set
//! `OMALE_CFG_*` env vars, which are process-wide and read by every boot.

use omale::{DevAuthenticator, Host, Open};
use omale_conformance::{Mode, Pinger, Tuner};
use serde_json::json;

fn tuner_host() -> Host<omale::Gated> {
    Host::new()
        .module(Tuner)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn pinger_host() -> Host<omale::Gated> {
    Host::new()
        .module(Pinger::new(Mode::Count))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

/// Env overrides the file, the file overrides `.config_value`, untouched
/// fields keep their values, and routes see the same resolved config.
#[tokio::test]
async fn layers_resolve_env_over_file_over_code_over_defaults() -> anyhow::Result<()> {
    // Removed right after the boot, before any other test can observe it.
    std::env::set_var("OMALE_CFG_TUNER__NESTED__DEPTH", "42");
    let spawned = omale::testing::spawn(
        tuner_host()
            .config_value("tuner", json!({"label": "from-code", "level": 1}))
            .config_toml("[tuner]\nlabel = \"from-file\"\n[tuner.nested]\ndepth = 3\n"),
    )
    .await;
    std::env::remove_var("OMALE_CFG_TUNER__NESTED__DEPTH");
    let app = spawned?;

    let mc = app.module_ctx::<Tuner>("tuner");
    let cfg = mc.config();
    assert_eq!(cfg.label.as_deref(), Some("from-file"), "file beats code");
    assert_eq!(cfg.level, 1, "code layer survives the merge");
    assert_eq!(cfg.nested.depth, 42, "env beats file");

    let (status, body) = app.req("GET", "/tuner", Some("u"), None).await?;
    assert_eq!(status, 200);
    assert_eq!(body, json!("from-file"), "routes read the same config");
    Ok(())
}

#[tokio::test]
async fn a_bad_section_fails_the_boot_naming_the_module() {
    let err =
        omale::testing::spawn(tuner_host().config_toml("[tuner]\nlevel = \"not a number\"\n"))
            .await
            .err()
            .expect("boot must fail");
    assert!(err.to_string().contains("tuner"), "unexpected error: {err}");
}

#[tokio::test]
async fn keys_for_a_configless_module_fail_the_boot() {
    let err = omale::testing::spawn(pinger_host().config_toml("[pinger]\nx = 1\n"))
        .await
        .err()
        .expect("boot must fail");
    assert!(
        err.to_string().contains("pinger"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn an_empty_section_counts_as_absent() -> anyhow::Result<()> {
    omale::testing::spawn(pinger_host().config_toml("[pinger]\n")).await?;
    Ok(())
}

#[tokio::test]
async fn a_config_value_for_an_unknown_module_fails_the_boot() {
    let err = omale::testing::spawn(pinger_host().config_value("ghost", json!({"x": 1})))
        .await
        .err()
        .expect("boot must fail");
    assert!(err.to_string().contains("ghost"), "unexpected error: {err}");
}

/// Resources never come from env (settings do): an `OMALE_CFG_*__DECLARED__`
/// var fails the boot.
#[tokio::test]
async fn resources_never_come_from_env() {
    // A module only this test composes: the env var reaches no other boot.
    struct EnvOnly;
    impl omale::Module for EnvOnly {
        type Config = ();
        fn name(&self) -> &'static str {
            "envonly"
        }
    }
    std::env::set_var("OMALE_CFG_ENVONLY__DECLARED__TAG__X__LABEL", "L");
    let res = omale::testing::spawn(
        Host::new()
            .module(EnvOnly)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await;
    std::env::remove_var("OMALE_CFG_ENVONLY__DECLARED__TAG__X__LABEL");
    let err = res.err().expect("boot must fail").to_string();
    assert!(err.contains("declared"), "{err}");
}
