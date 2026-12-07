//! The `tasks` module's UI remote (`ui/`), compiled in only with cargo
//! feature `ui`; the plain example builds without Node. `build.rs` builds
//! one Vite bundle per surface into `$OUT_DIR/ui/<surface>`.

#[cfg(feature = "ui")]
pub use built::{frontend, nav};

#[cfg(feature = "ui")]
mod built {
    use omale::{Frontend, Nav, NavEntry, UiSurface};

    use crate::reports_requirement;

    static USER_UI: omale::Dir = omale::include_dir!("$OUT_DIR/ui/user");
    // A separate bundle: operator code is never served on the app listener.
    static OPERATOR_UI: omale::Dir = omale::include_dir!("$OUT_DIR/ui/operator");

    pub fn frontend() -> Option<Frontend> {
        Some(Frontend {
            user: Some(UiSurface {
                assets: &USER_UI,
                entry: "src/user.tsx",
                nav: &[
                    NavEntry {
                        label: "Tasks",
                        path: "/ui/tasks",
                    },
                    NavEntry {
                        label: "Report",
                        path: "/ui/report",
                    },
                ],
            }),
            operator: Some(UiSurface {
                assets: &OPERATOR_UI,
                entry: "src/operator.tsx",
                nav: &[NavEntry {
                    label: "All tasks",
                    path: "/ui/all-tasks",
                }],
            }),
            // The shell hands every remote its own React: the versions
            // must agree; the host checks at boot.
            shared: omale_shell::SHARED,
        })
    }

    pub fn nav() -> Vec<Nav> {
        vec![
            Nav::user("/ui/tasks").icon("list-checks"),
            // Display only: the route the page calls carries the same gate.
            Nav::user("/ui/report")
                .icon("bar-chart-3")
                .requires(reports_requirement()),
            Nav::operator("/ui/all-tasks").icon("building"),
        ]
    }
}

#[cfg(not(feature = "ui"))]
pub fn frontend() -> Option<omale::Frontend> {
    None
}

// Without the UI there are no nav entries to describe, and a `Nav` naming an
// undeclared entry fails the boot.
#[cfg(not(feature = "ui"))]
pub fn nav() -> Vec<omale::Nav> {
    Vec::new()
}

/// With the UI built, the default shell composes every module's remote.
#[cfg(feature = "ui")]
pub fn with_shell(host: omale::Host) -> omale::Host {
    host.module(omale_shell::Shell)
}

#[cfg(not(feature = "ui"))]
pub fn with_shell(host: omale::Host) -> omale::Host {
    host
}
