//! No child processes here: a spawned child inherits open fds, the lock
//! test's too.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use omale_ui_build::install;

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

fn age(p: &Path, secs: u64) {
    let t = SystemTime::now() - Duration::from_secs(secs);
    fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

#[test]
fn workspace_root_is_the_nearest_pnpm_workspace() {
    let d = scratch("root");
    write(&d.join("pnpm-workspace.yaml"), "packages: [crates/*/ui]\n");
    let ui = d.join("crates/a/ui");
    write(&ui.join("package.json"), "{}");
    assert_eq!(install::workspace_root(&ui), d);
    // A standalone package (no workspace above) is its own root.
    let lone = scratch("lone");
    write(&lone.join("package.json"), "{}");
    assert_eq!(install::workspace_root(&lone), lone);
}

#[test]
fn install_needed_until_stamped_and_again_when_the_lockfile_moves() {
    let d = scratch("stamp");
    write(&d.join("pnpm-workspace.yaml"), "packages: [ui]\n");
    write(&d.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n");
    let ui = d.join("ui");
    write(&ui.join("package.json"), r#"{"dependencies":{"vite":"6"}}"#);
    assert!(install::needed(&d), "no node_modules yet");

    age(&d.join("pnpm-lock.yaml"), 60);
    age(&d.join("pnpm-workspace.yaml"), 60);
    install::stamp(&d);
    assert!(!install::needed(&d), "fresh install");

    // Back-date the stamp: file times come from the kernel's coarse clock,
    // so a lockfile written right after the stamp can carry the very same
    // mtime and read as not newer.
    age(&d.join("node_modules/.omale-ui-build-installed"), 30);
    write(
        &d.join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n# changed\n",
    );
    assert!(install::needed(&d), "lockfile newer than the install");
    install::stamp(&d);
    assert!(!install::needed(&d));

    // A wiped tree (the stamp lives in the root node_modules) needs one.
    fs::remove_dir_all(d.join("node_modules")).unwrap();
    assert!(install::needed(&d));
}

#[test]
fn source_dependencies_are_link_and_file_paths() {
    let d = scratch("links");
    fs::create_dir_all(d.join("kit")).unwrap();
    fs::create_dir_all(d.join("old")).unwrap();
    let ui = d.join("ui");
    write(
        &ui.join("package.json"),
        r#"{"dependencies":{"@x/kit":"link:../kit","@x/old":"file:../old","@x/gone":"link:../nope","react":"19.3.0"}}"#,
    );
    let deps = install::source_dependencies(&ui);
    assert_eq!(deps, vec![ui.join("../kit"), ui.join("../old")]);
}

#[test]
fn the_install_lock_spans_every_workspace() {
    // A product's install walks its upstreams' checkouts: it must never
    // overlap an upstream's own install there, under another root.
    let a = scratch("lock-a");
    let b = scratch("lock-b");
    let held = install::Lock::exclusive(&a);
    assert!(
        install::Lock::try_exclusive(&a).is_none(),
        "same root: held"
    );
    assert!(
        install::Lock::try_exclusive(&b).is_none(),
        "other root: held too"
    );
    drop(held);
    assert!(install::Lock::try_exclusive(&b).is_some(), "released");
}

#[test]
fn installs_and_builds_never_prompt_or_reinstall_on_their_own() {
    assert_eq!(install::INSTALL[..2], ["install", "--frozen-lockfile"]);
    assert!(install::INSTALL.contains(&"--config.confirm-modules-purge=false"));
    // pnpm's pre-run check would install outside the lock.
    assert_eq!(install::RUN_BUILD[1..], ["run", "build"]);
    assert!(install::RUN_BUILD[0] == "--config.verify-deps-before-run=false");
}

#[test]
fn a_new_cargo_resolution_makes_an_install_due() {
    // A pin bump rewrites Cargo.lock with no pnpm input changing, yet the
    // `.deps/` links are stale.
    let d = scratch("cargo-lock");
    write(&d.join("pnpm-workspace.yaml"), "packages: [ui]\n");
    write(&d.join("pnpm-lock.yaml"), "lockfileVersion: '9.0'\n");
    write(&d.join("Cargo.lock"), "version = 4\n");
    fs::create_dir_all(d.join(".deps/up/kit")).unwrap();
    for f in ["pnpm-workspace.yaml", "pnpm-lock.yaml", "Cargo.lock"] {
        age(&d.join(f), 60);
    }
    install::stamp(&d);
    assert!(!install::needed(&d), "fresh install");

    age(&d.join("node_modules/.omale-ui-build-installed"), 30);
    write(
        &d.join("Cargo.lock"),
        "version = 4\n# the upstream at another tag\n",
    );
    assert!(
        install::needed(&d),
        "cargo resolved again after the install"
    );
}

#[test]
fn a_ui_build_reruns_on_every_build_input_and_config() {
    let d = scratch("inputs");
    let ui = d.join("ui");
    for f in [
        "src/main.tsx",
        "package.json",
        "index.html",
        "public/logo.svg",
        "vite.config.mts",
        "tsconfig.json",
        "tsconfig.app.json",
        "tailwind.config.cjs",
        "tailwind-preset.config.ts",
        "postcss.config.js",
        ".postcssrc.json",
        ".env",
        ".env.production",
        ".browserslistrc",
        // Not the build's.
        "README.md",
        "vitest.config.ts",
        "test/a.test.ts",
        "node_modules/x/index.js",
    ] {
        write(&ui.join(f), "");
    }
    let mut got: Vec<String> = install::ui_inputs(&ui)
        .iter()
        .map(|p| p.strip_prefix(&ui).unwrap().to_string_lossy().into_owned())
        .collect();
    got.sort();
    assert_eq!(
        got,
        [
            ".browserslistrc",
            ".env",
            ".env.production",
            ".postcssrc.json",
            "index.html",
            "package.json",
            "postcss.config.js",
            "public",
            "src",
            "tailwind-preset.config.ts",
            "tailwind.config.cjs",
            "tsconfig.app.json",
            "tsconfig.json",
            "vite.config.mts",
        ]
    );
}
