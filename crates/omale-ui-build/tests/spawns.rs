//! The missing-pnpm error: this spawns a process (the absent pnpm) and
//! stays out of `helpers.rs`, whose lock test a spawned child inheriting a
//! lock fd could otherwise flake.

use std::fs;
use std::path::PathBuf;

use omale_ui_build::install;

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("omale-ui-build-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_missing_pnpm_is_a_clear_error() {
    let d = scratch("missing");
    let err = std::panic::catch_unwind(|| {
        install::run("omale-ui-build-no-such-pnpm", &d, &["install"]);
    })
    .unwrap_err();
    let msg = err.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(msg.contains("pnpm"), "{msg}");
    assert!(msg.contains("corepack enable"), "{msg}");
}
