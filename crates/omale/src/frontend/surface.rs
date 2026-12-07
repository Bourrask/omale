use std::collections::BTreeMap;

use include_dir::Dir;
use schemars::JsonSchema;
use serde::Serialize;

use super::NavEntry;
use crate::entitlement::Requirements;

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Frontend {
    pub user: Option<UiSurface>,
    pub operator: Option<UiSurface>,
    /// Exact-pinned shared singleton versions this module's UI was built
    /// against, e.g. `[("react", "19.1.0")]`. The shell loads one copy for
    /// every remote: boot fails unless all modules pin the same version.
    pub shared: &'static [(&'static str, &'static str)],
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct UiSurface {
    #[serde(skip)]
    #[schemars(skip)]
    pub assets: &'static Dir<'static>,
    /// Source entry name as known to the bundler, e.g. `"src/main.ts"`.
    /// Resolved to the hashed output file via the Vite build manifest
    /// (`.vite/manifest.json`) inside `assets` if present; otherwise treated
    /// as a literal file path inside `assets`.
    pub entry: &'static str,
    pub nav: &'static [NavEntry],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
    /// The end-user surface (app listener).
    User,
    /// The operator surface (operator listener only).
    Operator,
}

/// A named component a module's UI remote exports besides its pages, letting
/// a shell compose one page from several modules' widgets while each
/// widget still talks only to its own module's API. Its manifest `state` is
/// evaluated exactly as a route gated by `omale::requires` would be, but is
/// display only: pair a gated widget's routes with the matching `requires`
/// layer.
#[derive(Clone, Debug)]
pub struct Widget {
    pub(crate) name: &'static str,
    pub(crate) surface: SurfaceKind,
    pub(crate) requires: Requirements,
}

impl Widget {
    /// A widget of the module's `user` surface. `name` is lowercase
    /// kebab-case (`[a-z0-9-]`, starting with a letter) and is the key the
    /// remote exports it under (`defineRemote({ widgets: { <name>: … } })`).
    pub fn user(name: &'static str) -> Self {
        Self {
            name,
            surface: SurfaceKind::User,
            requires: Requirements::none(),
        }
    }

    /// A widget of the module's `operator` surface (listed only in the
    /// operator listener's manifest).
    pub fn operator(name: &'static str) -> Self {
        Self {
            surface: SurfaceKind::Operator,
            ..Self::user(name)
        }
    }

    /// The feature this widget needs on top of the module's own gate. With
    /// `Requirements::requires_producer`, an unwired widget is left out of the
    /// manifest (optional wiring).
    pub fn requires(mut self, requirements: Requirements) -> Self {
        self.requires = requirements;
        self
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn surface(&self) -> SurfaceKind {
        self.surface
    }
}

/// Boot check for `Module::boot_surfaces`: each surface declared, none twice.
pub(crate) fn validate_boot(
    module: &str,
    boot: &[SurfaceKind],
    frontend: Option<&Frontend>,
) -> anyhow::Result<()> {
    for (i, kind) in boot.iter().enumerate() {
        let (name, surface) = match kind {
            SurfaceKind::User => ("user", frontend.and_then(|f| f.user.as_ref())),
            SurfaceKind::Operator => ("operator", frontend.and_then(|f| f.operator.as_ref())),
        };
        anyhow::ensure!(
            surface.is_some(),
            "module '{module}' boots its {name} surface (Module::boot_surfaces) but declares \
             no {name} UI"
        );
        anyhow::ensure!(
            !boot[..i].contains(kind),
            "module '{module}' lists its {name} surface twice in Module::boot_surfaces"
        );
    }
    Ok(())
}

/// Boot check for `Module::widgets`: names well-formed and unique per
/// surface, each on a surface the module declares.
pub(crate) fn validate_widgets(
    module: &str,
    widgets: &[Widget],
    frontend: Option<&Frontend>,
) -> anyhow::Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for w in widgets {
        let well_formed = w.name.starts_with(|c: char| c.is_ascii_lowercase())
            && w.name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        anyhow::ensure!(
            well_formed,
            "module '{module}' declares widget '{}': widget names are lowercase kebab-case \
             ([a-z0-9-], starting with a letter)",
            w.name
        );
        let (kind, surface) = match w.surface {
            SurfaceKind::User => ("user", frontend.and_then(|f| f.user.as_ref())),
            SurfaceKind::Operator => ("operator", frontend.and_then(|f| f.operator.as_ref())),
        };
        anyhow::ensure!(
            surface.is_some(),
            "module '{module}' declares {kind} widget '{}' but no {kind} UI surface",
            w.name
        );
        anyhow::ensure!(
            seen.insert((kind, w.name)),
            "module '{module}' declares {kind} widget '{}' twice",
            w.name
        );
    }
    Ok(())
}

/// The surface's entry as a path inside its asset dir: the Vite manifest's
/// `file` for `entry` when `.vite/manifest.json` exists, else `entry`
/// itself if such a file exists. `None` when neither resolves.
pub(crate) fn resolve_entry(surface: &UiSurface) -> Option<String> {
    if let Some(manifest) = surface.assets.get_file(".vite/manifest.json") {
        let doc: serde_json::Value = serde_json::from_slice(manifest.contents()).ok()?;
        let file = doc.get(surface.entry)?.get("file")?.as_str()?;
        return surface.assets.get_file(file).map(|_| file.to_string());
    }
    surface
        .assets
        .get_file(surface.entry)
        .map(|_| surface.entry.to_string())
}

/// Shared-singleton agreement: every module pinning a key must pin the same
/// version, or boot fails naming both modules, the key and both versions.
pub(crate) fn agree_shared<'a>(
    frontends: impl IntoIterator<Item = (&'a str, &'a Frontend)>,
) -> anyhow::Result<BTreeMap<String, String>> {
    let mut agreed: BTreeMap<String, (String, &'a str)> = BTreeMap::new();
    for (module, f) in frontends {
        for (key, version) in f.shared {
            match agreed.get(*key) {
                Some((v, other)) if v != version => anyhow::bail!(
                    "frontend shared dependency conflict on '{key}': module '{other}' pins \
                     '{v}' but module '{module}' pins '{version}' — shared singletons must \
                     agree on one exact version"
                ),
                Some(_) => {}
                None => {
                    agreed.insert(key.to_string(), (version.to_string(), module));
                }
            }
        }
    }
    Ok(agreed.into_iter().map(|(k, (v, _))| (k, v)).collect())
}
