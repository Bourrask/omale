//! The framework-provided frontend shell. A product adds
//! `.module(omale_shell::Shell)` and gets a composed SPA: the shell fetches
//! `/manifest.json`, renders the nav and lazy-loads each module's ESM
//! remote; products never hand-maintain a module list.
//!
//! Every remote imports React by bare specifier through the import map the
//! shell injects, and all of them share the shell's single React instance.
//! A product replacing this shell keeps that contract through [`Bundle`]
//! (serving) and `kit/` (`@omale/shell-kit`, build + runtime).
//!
//! Composing [`Shell`] needs cargo feature `ui` (Node.js 22 + pnpm at build
//! time); everything else here builds without it.

mod bundle;
mod head;
mod module;
mod pages;

pub use bundle::{vendor_specifier, Bundle, BundleOptions};
pub use head::PageHead;
pub use module::{RemoteOverride, Shell, ShellConfig};
pub use pages::{ChooseVariant, PageVariants};

use std::sync::OnceLock;

pub const ID: omale::ModuleId = "shell";

/// Must equal `react`/`react-dom` in `ui/package.json`. Module remotes pin the
/// same value in their `Frontend::shared` and the host fails boot on a
/// mismatch, since two React copies in one page break hooks.
pub const REACT_VERSION: &str = "19.3.0";

/// Must match the Vite `base` in `ui/vite.config.ts`.
const ASSET_PREFIX: &str = "/_shell/";

static UI: omale::Dir = omale::include_dir!("$OUT_DIR/ui");

fn bundle() -> &'static Bundle {
    static BUNDLE: OnceLock<Bundle> = OnceLock::new();
    BUNDLE.get_or_init(|| Bundle::new(&UI, ASSET_PREFIX))
}

/// What a product shell declares as its `Frontend::shared`.
pub const SHARED: &[(&str, &str)] = &[("react", REACT_VERSION), ("react-dom", REACT_VERSION)];
