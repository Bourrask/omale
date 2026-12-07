//! Public only for the crate's tests.

use std::path::Path;
use std::process::Command;

mod inputs;
mod lock;

pub use inputs::{links_missing, source_dependencies, ui_inputs, workspace_root};
pub use lock::Lock;

pub const PNPM: &str = "pnpm";

/// Workspace-root files whose change makes an install due. `Cargo.lock`
/// stands for cargo's resolution: a pin bump rewrites it while no pnpm input
/// moves, and the `.deps/` links must follow the checkouts cargo now resolves.
/// This assumes the cargo and pnpm workspace roots are one directory.
pub const ROOT_INPUTS: [&str; 5] = [
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "package.json",
    ".pnpmfile.cjs",
    "Cargo.lock",
];

/// `confirm-modules-purge=false`: a tree linked from another pnpm store (a
/// dev container building the host's mounted workspace) would otherwise hit
/// a TTY prompt and abort.
pub const INSTALL: [&str; 3] = [
    "install",
    "--frozen-lockfile",
    "--config.confirm-modules-purge=false",
];

/// pnpm's own pre-run dependency check stays off: the install is this
/// crate's, under the lock.
pub const RUN_BUILD: [&str; 3] = ["--config.verify-deps-before-run=false", "run", "build"];

/// In the root `node_modules/`: a wiped tree counts as never installed.
const STAMP: &str = "node_modules/.omale-ui-build-installed";

/// Members add no check of their own: the linker is hoisted (a member has
/// a `node_modules/` only for nested versions), and adding a member changes
/// `pnpm-workspace.yaml`.
pub fn needed(root: &Path) -> bool {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let Some(installed) = modified(&root.join(STAMP)) else {
        return true;
    };
    ROOT_INPUTS
        .iter()
        .filter_map(|f| modified(&root.join(f)))
        .any(|m| m > installed)
}

pub fn stamp(root: &Path) {
    let p = root.join(STAMP);
    std::fs::create_dir_all(p.parent().expect("stamp has a parent")).expect("create node_modules");
    std::fs::write(&p, b"").expect("write the install stamp");
}

/// The checkout cargo took this crate from; passed to children as
/// `OMALE_UI_BUILD_DIR`, from which `.pnpmfile.cjs` links `.deps/omale`
/// without asking cargo.
pub const BUILD_DIR: &str = env!("CARGO_MANIFEST_DIR");

/// Runs the workspace's `.pnpmfile.cjs` (see [`crate::PNPMFILE`]), if any.
pub fn link_upstreams(root: &Path) {
    if root.join(".pnpmfile.cjs").is_file() {
        run("node", root, &[".pnpmfile.cjs"]);
    }
}

/// # Panics
/// On failure; a missing binary names the fix.
pub fn run(program: &str, dir: &Path, args: &[&str]) {
    let status = Command::new(program)
        .args(args)
        .current_dir(dir)
        // `link_upstreams` already linked under the lock: pnpm's own load
        // of `.pnpmfile.cjs` skips linking.
        .env("OMALE_UI_BUILD_DIR", BUILD_DIR)
        .env("OMALE_UI_DEPS_LINKED", "1")
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "building the UI in {} needs Node.js + pnpm on PATH ({program}: {e}) — run \
                 `corepack enable` (the pinned version is the workspace package.json's \
                 packageManager)",
                dir.display()
            )
        });
    if !status.success() {
        panic!(
            "`{program} {}` failed in {} ({status})",
            args.join(" "),
            dir.display()
        );
    }
}
