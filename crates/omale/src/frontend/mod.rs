//! Module UIs: assets embedded at compile time and served by the host under
//! `/<module-id>/_ui/…`. Operator surfaces are served only on the operator
//! listener, which can sit behind a stricter authenticator than the app's.

mod assets;
mod manifest;
pub(crate) mod me;
mod nav;
mod surface;

pub use assets::serve_dir_route;
pub use manifest::{ManifestDoc, ManifestModule, ManifestNav, ManifestUi, ManifestWidget, UiState};
pub(crate) use manifest::{ManifestSlot, ManifestState, NavSlot, SlotUi, WidgetSlot};
pub use me::{MeDoc, MeOrg};
pub(crate) use nav::validate_nav;
pub use nav::{BadgeTone, Nav, NavBadge, NavEntry};
pub(crate) use surface::{agree_shared, resolve_entry, validate_boot, validate_widgets};
pub use surface::{Frontend, SurfaceKind, UiSurface, Widget};

/// Where a module's UI assets are served, whatever its route mount: a remote
/// is built for this one absolute base, and the manifest's entry URLs use it.
pub(crate) fn ui_base(module: &str) -> String {
    format!("/{module}/_ui/")
}
