//! One test per process: it sets the build-script environment, which every
//! thread shares.

use std::fs;

#[test]
fn a_feature_gated_build_runs_only_with_its_feature() {
    let out = std::env::temp_dir().join(format!("omale-ui-build-gate-{}", std::process::id()));
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).unwrap();
    std::env::set_var("OUT_DIR", &out);
    std::env::remove_var("CARGO_FEATURE_SOME_UI");
    // Left by an earlier build with the feature on.
    fs::create_dir_all(out.join("ui")).unwrap();
    fs::write(out.join("ui/stale.js"), "").unwrap();

    let mut ran = false;
    assert!(!omale_ui_build::build_if_feature("some-ui", || ran = true));
    assert!(!ran, "no feature, no build");
    let ui = out.join("ui");
    assert!(ui.is_dir(), "include_dir! still needs the directory");
    assert_eq!(fs::read_dir(&ui).unwrap().count(), 0);

    std::env::set_var("CARGO_FEATURE_SOME_UI", "1");
    assert!(omale_ui_build::build_if_feature("some-ui", || ran = true));
    assert!(ran);
}
