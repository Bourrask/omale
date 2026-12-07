use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Frontend, SurfaceKind};
use crate::entitlement::Requirements;

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct NavEntry {
    pub label: &'static str,
    /// Client-side route in the shell, conventionally `"/ui/<something>"`.
    pub path: &'static str,
}

/// Enriches one [`NavEntry`] a surface declares with an icon, localized
/// labels, a default section, a badge endpoint and child pages. Declared on
/// the module rather than as `NavEntry` fields, which keeps plain
/// `NavEntry { label, path }` literals valid.
///
/// Children are real nav entries, one level deep, gated like any entry:
/// locked when the module or the parent is, else by their own
/// [`Nav::requires`]; an unwired child is left out of the manifest.
/// Everything is a default the product shell may override. The manifest is
/// display only, so pair a gated child's routes with the matching `requires`
/// layer.
#[derive(Clone, Debug)]
pub struct Nav {
    /// `None` for a child page (it lives on its parent's surface).
    pub(crate) surface: Option<SurfaceKind>,
    pub(crate) path: &'static str,
    /// A child's default label (a top-level entry's is its `NavEntry`'s).
    pub(crate) label: Option<&'static str>,
    pub(crate) labels: Vec<(&'static str, &'static str)>,
    pub(crate) icon: Option<&'static str>,
    pub(crate) section: Option<&'static str>,
    pub(crate) badge: Option<&'static str>,
    pub(crate) requires: Option<Requirements>,
    pub(crate) children: Vec<Nav>,
}

impl Nav {
    fn at(surface: Option<SurfaceKind>, path: &'static str, label: Option<&'static str>) -> Self {
        Self {
            surface,
            path,
            label,
            labels: Vec::new(),
            icon: None,
            section: None,
            badge: None,
            requires: None,
            children: Vec::new(),
        }
    }

    /// Metadata for the `user` surface's nav entry at `path`.
    pub fn user(path: &'static str) -> Self {
        Self::at(Some(SurfaceKind::User), path, None)
    }

    /// Metadata for the `operator` surface's nav entry at `path`.
    pub fn operator(path: &'static str) -> Self {
        Self::at(Some(SurfaceKind::Operator), path, None)
    }

    /// A child page (for [`Nav::child`]): its default label and its own
    /// client route, conventionally below the parent's.
    pub fn page(label: &'static str, path: &'static str) -> Self {
        Self::at(None, path, Some(label))
    }

    /// The label in `locale` (a lowercase BCP 47 language tag: `"fr"`,
    /// `"pt-br"`); the shell falls back to the default label.
    pub fn label(mut self, locale: &'static str, text: &'static str) -> Self {
        self.labels.push((locale, text));
        self
    }

    /// An icon name (lowercase kebab-case, lucide's spelling, e.g.
    /// `"mail"`, `"credit-card"`). Shells render a curated set and fall back
    /// to a generic icon for any other name.
    pub fn icon(mut self, name: &'static str) -> Self {
        self.icon = Some(name);
        self
    }

    /// The default section (lowercase kebab-case id) a shell places this
    /// entry in; the product may override it. Top-level entries only.
    pub fn section(mut self, id: &'static str) -> Self {
        self.section = Some(id);
        self
    }

    /// A module-relative GET path answering a [`NavBadge`] (e.g.
    /// `"/operator/badges/tasks"`), published absolute under the module's
    /// mount. Keep it cheap: shells poll it.
    pub fn badge(mut self, path: &'static str) -> Self {
        self.badge = Some(path);
        self
    }

    /// The feature this entry needs on top of its module's gate (as
    /// `Module::nav_requires`, which may name it instead — not both).
    pub fn requires(mut self, requirements: Requirements) -> Self {
        self.requires = Some(requirements);
        self
    }

    pub fn child(mut self, page: Nav) -> Self {
        self.children.push(page);
        self
    }

    pub fn path(&self) -> &'static str {
        self.path
    }
}

/// What a [`Nav::badge`] endpoint answers: a small count and/or a tone. A
/// shell shows nothing for `count: null | 0` with a neutral tone, a dot for
/// a non-neutral tone without a count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NavBadge {
    pub count: Option<u64>,
    pub tone: BadgeTone,
}

impl NavBadge {
    pub fn count(n: u64) -> Self {
        Self {
            count: Some(n),
            tone: BadgeTone::Neutral,
        }
    }

    pub fn none() -> Self {
        Self::default()
    }

    pub fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum BadgeTone {
    #[default]
    Neutral,
    Info,
    Warning,
    Danger,
}

fn kebab(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn locale_tag(s: &str) -> bool {
    let mut parts = s.split('-');
    let lang = parts.next().unwrap_or_default();
    (2..=3).contains(&lang.len())
        && lang.chars().all(|c| c.is_ascii_lowercase())
        && parts.all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// Boot check for `Module::nav` (+ `nav_requires` overlap): every top-level
/// `Nav` names a nav entry its surface declares, once; children are one
/// level deep, labelled, on paths unique within the surface; names are
/// well-formed.
pub(crate) fn validate_nav(
    module: &str,
    nav: &[Nav],
    frontend: Option<&Frontend>,
    nav_requires: &[(&'static str, Requirements)],
) -> anyhow::Result<()> {
    let mut seen_top = std::collections::BTreeSet::new();
    let mut paths: std::collections::BTreeSet<(&str, &str)> = std::collections::BTreeSet::new();
    let surface_of = |kind: SurfaceKind| match kind {
        SurfaceKind::User => ("user", frontend.and_then(|f| f.user.as_ref())),
        SurfaceKind::Operator => ("operator", frontend.and_then(|f| f.operator.as_ref())),
    };
    for kind in [SurfaceKind::User, SurfaceKind::Operator] {
        let (name, s) = surface_of(kind);
        for e in s.map(|s| s.nav).unwrap_or_default() {
            paths.insert((name, e.path));
        }
    }
    for n in nav {
        let p = n.path;
        let Some(kind) = n.surface else {
            anyhow::bail!(
                "module '{module}' nav '{p}': Nav::page is a child — attach it with Nav::child \
                 to a Nav::user / Nav::operator entry"
            );
        };
        let (name, surface) = surface_of(kind);
        anyhow::ensure!(
            surface.is_some_and(|s| s.nav.iter().any(|e| e.path == p)),
            "module '{module}' declares {name} nav metadata for '{p}', which is none of its \
             {name} nav entries"
        );
        anyhow::ensure!(
            seen_top.insert((name, p)),
            "module '{module}' declares {name} nav metadata for '{p}' twice"
        );
        check_nav_meta(module, n, nav_requires)?;
        for c in &n.children {
            check_nav_child(module, c, name, &mut paths)?;
            check_nav_meta(module, c, nav_requires)?;
        }
    }
    Ok(())
}

/// `paths` holds the surface's nav paths so far; the child's is added.
fn check_nav_child<'a>(
    module: &str,
    c: &'a Nav,
    surface: &'a str,
    paths: &mut std::collections::BTreeSet<(&'a str, &'a str)>,
) -> anyhow::Result<()> {
    let cp = c.path;
    anyhow::ensure!(
        c.surface.is_none() && c.label.is_some_and(|l| !l.trim().is_empty()),
        "module '{module}' nav '{cp}': a child is a Nav::page with a non-empty label"
    );
    anyhow::ensure!(
        cp.starts_with('/'),
        "module '{module}' nav '{cp}': a child path starts with '/'"
    );
    anyhow::ensure!(
        c.children.is_empty(),
        "module '{module}' nav '{cp}': children are one level deep"
    );
    anyhow::ensure!(
        c.section.is_none(),
        "module '{module}' nav '{cp}': a section applies to top-level entries only"
    );
    anyhow::ensure!(
        paths.insert((surface, cp)),
        "module '{module}' nav '{cp}': the {surface} surface already has a nav entry there"
    );
    Ok(())
}

fn check_nav_meta(
    module: &str,
    n: &Nav,
    nav_requires: &[(&'static str, Requirements)],
) -> anyhow::Result<()> {
    let p = n.path;
    if let Some(icon) = n.icon {
        anyhow::ensure!(
            kebab(icon),
            "module '{module}' nav '{p}': icon '{icon}' is not lowercase kebab-case"
        );
    }
    if let Some(section) = n.section {
        anyhow::ensure!(
            kebab(section),
            "module '{module}' nav '{p}': section '{section}' is not lowercase kebab-case"
        );
    }
    for (locale, text) in &n.labels {
        anyhow::ensure!(
            locale_tag(locale),
            "module '{module}' nav '{p}': label locale '{locale}' is not a lowercase \
             language tag (\"fr\", \"pt-br\")"
        );
        anyhow::ensure!(
            !text.trim().is_empty(),
            "module '{module}' nav '{p}': empty '{locale}' label"
        );
    }
    if let Some(badge) = n.badge {
        anyhow::ensure!(
            badge.starts_with('/'),
            "module '{module}' nav '{p}': badge '{badge}' is not a module-relative path \
             starting with '/'"
        );
    }
    if n.requires.is_some() {
        anyhow::ensure!(
            !nav_requires.iter().any(|(r, _)| *r == p),
            "module '{module}' nav '{p}': requirements given both by Nav::requires and \
             nav_requires"
        );
    }
    Ok(())
}
