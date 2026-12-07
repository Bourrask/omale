#![cfg(feature = "node-tests")]
//! These spawn node (and a stand-in cargo) and stay out of `helpers.rs`,
//! whose lock test a spawned child could otherwise flake.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use omale_ui_build::{install, PNPMFILE};

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("omale-ui-build-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn write(p: &Path, s: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, s).unwrap();
}

/// `<d>/<name>`: a checkout (pnpm-workspace.yaml at its root) holding one
/// crate at `crates/<krate>`; returns the crate directory.
fn checkout(d: &Path, name: &str, krate: &str) -> PathBuf {
    write(&d.join(name).join("pnpm-workspace.yaml"), "packages: []\n");
    let c = d.join(name).join("crates").join(krate);
    write(&c.join("Cargo.toml"), "[package]\n");
    c
}

/// A consumer workspace at `<d>/app` declaring `upstreams` (JSON object).
fn consumer(d: &Path, upstreams: &str) -> PathBuf {
    let root = d.join("app");
    write(&root.join("pnpm-workspace.yaml"), "packages: [ui]\n");
    write(
        &root.join("package.json"),
        &format!(r#"{{"name":"app","uiUpstreams":{upstreams}}}"#),
    );
    write(&root.join(".pnpmfile.cjs"), PNPMFILE);
    root
}

fn node(root: &Path, envs: &[(&str, &Path)]) -> std::process::Output {
    let mut c = Command::new("node");
    c.arg(root.join(".pnpmfile.cjs"))
        .current_dir(root)
        .env_remove("OMALE_UI_BUILD_DIR")
        .env_remove("CARGO");
    for (k, v) in envs {
        c.env(k, v);
    }
    c.output().expect("node on PATH")
}

#[test]
fn the_build_hint_links_omale_without_cargo() {
    let d = scratch("hint");
    let crate_dir = checkout(&d, "omale", "omale-ui-build");
    let root = consumer(&d, r#"{"omale":"omale-ui-build"}"#);
    // No cargo at all: the hint alone must do.
    let out = node(
        &root,
        &[
            ("OMALE_UI_BUILD_DIR", &crate_dir),
            ("CARGO", Path::new("/nonexistent/cargo")),
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let link = root.join(".deps/omale");
    assert_eq!(
        fs::read_link(&link).unwrap(),
        PathBuf::from("../../omale"),
        "relative, so the tree works mounted elsewhere"
    );
    assert!(link.join("pnpm-workspace.yaml").is_file());
}

#[test]
fn other_upstreams_come_from_cargo_metadata_and_follow_it() {
    let d = scratch("metadata");
    let omale = checkout(&d, "omale", "omale-ui-build");
    let first = checkout(&d, "cat-a", "cat-prefs");
    let root = consumer(&d, r#"{"omale":"omale-ui-build","cat":"cat-prefs"}"#);
    // A stand-in cargo answering `cargo metadata` from a file.
    let answer = d.join("metadata.json");
    let cargo = d.join("cargo");
    write(&cargo, &format!("#!/bin/sh\ncat '{}'\n", answer.display()));
    Command::new("chmod")
        .arg("+x")
        .arg(&cargo)
        .status()
        .unwrap();
    let metadata = |dir: &Path| {
        format!(
            r#"{{"packages":[{{"name":"cat-prefs","manifest_path":"{}/Cargo.toml"}},{{"name":"serde","manifest_path":"/x/serde/Cargo.toml"}}]}}"#,
            dir.display()
        )
    };
    write(&answer, &metadata(&first));
    let out = node(&root, &[("OMALE_UI_BUILD_DIR", &omale), ("CARGO", &cargo)]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_link(root.join(".deps/cat")).unwrap(),
        PathBuf::from("../../cat-a")
    );

    // Cargo now resolves another checkout (a new tag, the override
    // switched): the link follows.
    let second = checkout(&d, "cat-b", "cat-prefs");
    write(&answer, &metadata(&second));
    let out = node(&root, &[("OMALE_UI_BUILD_DIR", &omale), ("CARGO", &cargo)]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_link(root.join(".deps/cat")).unwrap(),
        PathBuf::from("../../cat-b")
    );
}

#[test]
fn the_outer_builds_target_flags_never_reach_cargo_metadata() {
    let d = scratch("cross");
    let krate = checkout(&d, "cat", "cat-prefs");
    write(
        &krate.join("Cargo.toml"),
        "[package]\nname = \"cat-prefs\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
    );
    write(&krate.join("src/lib.rs"), "");
    let root = consumer(&d, r#"{"cat":"cat-prefs"}"#);
    write(
        &root.join("Cargo.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n\
             [dependencies]\ncat-prefs = {{ path = \"{}\" }}\n\n[workspace]\n",
            krate.display()
        ),
    );
    write(&root.join("src/lib.rs"), "");
    // A build script of a cross build (cargo-xwin to windows-msvc) sees the
    // target's flags and linker; the real cargo must locate the crate anyway.
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = Command::new("node")
        .arg(root.join(".pnpmfile.cjs"))
        .current_dir(&root)
        .env_remove("OMALE_UI_BUILD_DIR")
        .env("CARGO", &cargo)
        .env("CARGO_NET_OFFLINE", "true")
        .env(
            "CARGO_ENCODED_RUSTFLAGS",
            "-Clinker-flavor=lld-link\x1f-Cbogus-flag",
        )
        .env("RUSTFLAGS", "-Cbogus-flag")
        .env("RUSTC_WRAPPER", "/nonexistent/wrapper")
        .env("CARGO_BUILD_TARGET", "x86_64-pc-windows-msvc")
        .env(
            "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS",
            "-Cbogus-flag",
        )
        .env("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", "lld-link")
        .output()
        .expect("node on PATH");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_link(root.join(".deps/cat")).unwrap(),
        PathBuf::from("../../cat")
    );
}

#[test]
fn a_crate_missing_from_the_graph_fails_the_install() {
    let d = scratch("absent");
    let root = consumer(&d, r#"{"cat":"cat-prefs"}"#);
    let cargo = d.join("cargo");
    write(&cargo, "#!/bin/sh\necho '{\"packages\":[]}'\n");
    Command::new("chmod")
        .arg("+x")
        .arg(&cargo)
        .status()
        .unwrap();
    let out = node(&root, &[("CARGO", &cargo)]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("cat-prefs"), "{err}");
}

#[test]
fn a_run_or_test_never_relinks() {
    let d = scratch("quiet");
    let omale = checkout(&d, "omale", "omale-ui-build");
    let root = consumer(&d, r#"{"omale":"omale-ui-build"}"#);
    // Loaded the way pnpm loads it for `pnpm run build`.
    let out = Command::new("node")
        .args([
            "-e",
            "process.argv = [process.argv[0], 'pnpm', 'run', 'build']; require('./.pnpmfile.cjs')",
        ])
        .current_dir(&root)
        .env("OMALE_UI_BUILD_DIR", &omale)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!root.join(".deps").exists());
    // …and for `pnpm install`.
    let out = Command::new("node")
        .args(["-e", "process.argv = [process.argv[0], 'pnpm', 'install', '--frozen-lockfile']; require('./.pnpmfile.cjs')"])
        .current_dir(&root)
        .env("OMALE_UI_BUILD_DIR", &omale)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(root.join(".deps/omale").exists());
}

#[test]
fn a_missing_link_target_makes_an_install_due() {
    let d = scratch("due");
    let root = d.join("app");
    let ui = root.join("ui");
    write(
        &ui.join("package.json"),
        r#"{"dependencies":{"@x/kit":"link:../.deps/omale/kit","react":"19.3.0"}}"#,
    );
    assert!(install::links_missing(&ui));
    fs::create_dir_all(root.join(".deps/omale/kit")).unwrap();
    assert!(!install::links_missing(&ui));
}
