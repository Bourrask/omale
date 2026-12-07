//! Build-script helper for crates that embed a pnpm-built UI. The UI is
//! built into cargo's `OUT_DIR`, never into the source tree, and no `dist/`
//! lives in git; the crate embeds it with `include_dir!("$OUT_DIR/ui")`.
//! Cargo is told every UI input, because `include_dir!` alone tracks nothing.
//! Node.js and pnpm must be on `PATH` whenever a build runs; [`build_if_feature`]
//! makes that opt-in behind a cargo feature.
//!
//! ```no_run
//! // in build.rs's `main`
//! omale_ui_build::build("ui");
//! ```

use std::path::{Path, PathBuf};

pub mod install;

/// The text a repo compiling upstream UI sources keeps as its root
/// `.pnpmfile.cjs`. It links `.deps/<name>` (named in the root package.json's
/// `uiUpstreams`) to the checkout cargo resolved for that upstream: a UI
/// always compiles the upstream sources of the very version its Rust side
/// links, and a lone clone needs nothing beyond cargo's own fetch.
pub const PNPMFILE: &str = include_str!("../pnpmfile.cjs");

/// Runs `build` only when the crate's cargo feature `feature` is on;
/// Node.js and pnpm are needed only by those who enable it. Otherwise leaves
/// an empty `$OUT_DIR/ui`, which `include_dir!` still requires. Returns
/// whether it built.
///
/// ```no_run
/// // in build.rs's `main`
/// omale_ui_build::build_if_feature("ui", || omale_ui_build::build("ui"));
/// ```
pub fn build_if_feature(feature: &str, build: impl FnOnce()) -> bool {
    let var = format!("CARGO_FEATURE_{}", feature.to_uppercase().replace('-', "_"));
    if std::env::var_os(var).is_some() {
        build();
        return true;
    }
    let out = PathBuf::from(env("OUT_DIR")).join("ui");
    // Cargo keeps one OUT_DIR across feature sets: a build left from when the
    // feature was on must not be embedded.
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).expect("create OUT_DIR/ui");
    // Without it cargo reruns this script on any change in the package.
    println!("cargo:rerun-if-changed=build.rs");
    false
}

/// Builds the Vite project at `<crate>/<ui_dir>` into `$OUT_DIR/ui`.
///
/// # Panics
/// When pnpm is missing, a step fails, or Vite wrote no build manifest.
pub fn build(ui_dir: &str) {
    let out = build_with(ui_dir, |out| {
        vec!["--outDir".into(), out.into(), "--emptyOutDir".into()]
    });
    if !out.join(".vite/manifest.json").is_file() {
        panic!(
            "the UI build produced no .vite/manifest.json in {} — does vite.config.ts set \
             build.manifest?",
            out.display()
        );
    }
}

/// A module remote with several surfaces (`user`, `operator`), one Vite build
/// each into `$OUT_DIR/ui/<surface>`, embedded separately: operator code is
/// never served on the app listener. `ui/package.json`'s build script must
/// end in `omale-remote-build <surfaces…>` (it receives `--outDir $OUT_DIR/ui`).
pub fn build_surfaces(ui_dir: &str, surfaces: &[&str]) {
    let out = build_with(ui_dir, |out| vec!["--outDir".into(), out.into()]);
    for s in surfaces {
        if !out.join(s).join(".vite/manifest.json").is_file() {
            panic!(
                "the UI build produced no {s}/.vite/manifest.json in {} — does the build script \
                 run `omale-remote-build {}`?",
                out.display(),
                surfaces.join(" ")
            );
        }
    }
}

/// Runs `pnpm run build <args(out)>` for any pnpm-built UI, where `out` is
/// `$OUT_DIR/ui` (e.g. an esbuild script given `--outfile=<out>/app.js`).
/// Returns `out`.
pub fn build_with(ui_dir: &str, args: impl FnOnce(&str) -> Vec<String>) -> PathBuf {
    let manifest = PathBuf::from(env("CARGO_MANIFEST_DIR"));
    let ui = manifest.join(ui_dir);
    let out = PathBuf::from(env("OUT_DIR")).join("ui");
    std::fs::create_dir_all(&out).expect("create OUT_DIR/ui");
    let root = install::workspace_root(&ui);

    for p in install::ui_inputs(&ui) {
        rerun_if_changed(&p);
    }
    for f in install::ROOT_INPUTS {
        rerun_if_exists(&root.join(f));
    }
    {
        // Parallel build scripts of one cargo build must not race on a
        // `node_modules/`.
        let _exclusive = install::Lock::exclusive(&root);
        if install::needed(&root) || install::links_missing(&ui) {
            install::link_upstreams(&root);
            install::run(install::PNPM, &root, &install::INSTALL);
            install::stamp(&root);
        }
    }
    // After the install: the `link:` targets under `.deps/` exist only once
    // linked, and cargo keeps only the last run's rerun list.
    for dep in install::source_dependencies(&ui) {
        rerun_if_changed(&dep);
    }
    let _shared = install::Lock::shared(&root);
    let extra = args(out.to_str().expect("OUT_DIR is valid UTF-8"));
    let mut argv = install::RUN_BUILD.to_vec();
    argv.extend(extra.iter().map(String::as_str));
    install::run(install::PNPM, &ui, &argv);
    out
}

fn env(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("{key} unset — call from a build script"))
}

fn rerun_if_changed(p: &Path) {
    println!("cargo:rerun-if-changed={}", p.display());
}

fn rerun_if_exists(p: &Path) {
    if p.exists() {
        rerun_if_changed(p);
    }
}
