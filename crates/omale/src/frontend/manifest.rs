use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Serialize;

use super::Nav;
use crate::entitlement::{gate_decision, GateError, OrgContext, RequiresState};

/// Built per caller, with each surface's entitlement state; products never
/// hand-maintain module lists.
/// The operator listener serves the same shape built from `operator` surfaces;
/// the app listener's manifest never mentions them.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ManifestDoc {
    /// Shared singleton versions every module's UI agreed on at boot.
    pub shared: BTreeMap<String, String>,
    pub modules: Vec<ManifestModule>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ManifestModule {
    pub id: String,
    /// Where the module's routes are mounted: `"/<id>"`, or `"/"` for a
    /// module mounted at the root.
    pub mount: String,
    /// Present only for modules declaring this listener's surface: `user`
    /// on the app listener, `operator` on the operator listener.
    pub ui: Option<ManifestUi>,
    /// Each read edge (subject as the contract spells it) → whether a producer
    /// is wired, for a UI to hide what depends on an unwired one. Omitted when
    /// the module reads nothing.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub wired: BTreeMap<String, bool>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ManifestUi {
    /// Absolute URL of the resolved (hashed) entry, e.g.
    /// `"/<id>/_ui/assets/entry-<hash>.js"`.
    pub entry: String,
    pub nav: Vec<ManifestNav>,
    pub state: UiState,
    /// Named components the remote exports besides its pages
    /// (`Module::widgets`). Omitted when the module declares none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub widgets: Vec<ManifestWidget>,
    /// The shell loads this remote at startup and calls its `boot` export
    /// (`Module::boot`) — instrumentation that runs on every page, not on
    /// one of the module's own. Omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub boot: bool,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ManifestWidget {
    /// The key the remote exports it under (`widgets: { <name>: … }`).
    pub name: String,
    /// The feature this widget needs (`Widget::requires`), if any.
    pub feature: Option<String>,
    /// `locked` when the module is, or when the caller would not pass the
    /// widget's own requirement, the same rule as a nav entry.
    pub state: UiState,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct ManifestNav {
    /// The default label (the module's `NavEntry`/`Nav::page` label).
    pub label: String,
    pub path: String,
    /// The feature this entry needs (`Module::nav_requires`,
    /// `Nav::requires`), if any.
    pub feature: Option<String>,
    /// `locked` when the module (or, for a child, its parent) is, or when
    /// the caller would not pass this entry's own requirement; the shell
    /// shows it locked.
    pub state: UiState,
    /// Localized labels by lowercase language tag (`Module::nav`); the
    /// shell falls back to `label`. The keys below are omitted when the
    /// module declares none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// Icon name (lucide spelling); shells fall back to a generic icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Default section id; the product shell may override it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// Absolute URL of the entry's badge endpoint (answers a `NavBadge`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    /// Sub-pages, each a nav entry of its own (one level deep).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<ManifestNav>,
}

impl ManifestNav {
    pub(crate) fn plain(label: &str, path: &str, feature: Option<String>) -> Self {
        Self {
            label: label.to_string(),
            path: path.to_string(),
            feature,
            state: UiState::Enabled, // per request
            labels: BTreeMap::new(),
            icon: None,
            section: None,
            badge: None,
            children: Vec::new(),
        }
    }

    /// Apply `Nav` metadata; `mount` prefixes the badge path.
    pub(crate) fn with_meta(mut self, n: &Nav, mount: &str) -> Self {
        self.labels = n
            .labels
            .iter()
            .map(|(l, t)| (l.to_string(), t.to_string()))
            .collect();
        self.icon = n.icon.map(str::to_string);
        self.section = n.section.map(str::to_string);
        self.badge = n
            .badge
            .map(|b| format!("{}{b}", mount.trim_end_matches('/')));
        self
    }
}

/// Whether the caller would pass the module's entitlement gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum UiState {
    Enabled,
    Locked,
}

/// Boot-time manifest data; `state` is filled per request.
pub(crate) struct ManifestState {
    pub shared: BTreeMap<String, String>,
    pub modules: Vec<ManifestSlot>,
    /// `Host::seatless_roles`, for `?org=` contexts.
    pub seatless: std::sync::Arc<std::collections::BTreeSet<String>>,
}

/// A nav entry (children emptied), its own gate (`Module::nav_requires`,
/// `Nav::requires`), if any, and its children, each with its own gate.
pub(crate) struct NavSlot {
    pub nav: ManifestNav,
    pub gate: Option<RequiresState>,
    pub children: Vec<(ManifestNav, Option<RequiresState>)>,
}

pub(crate) type WidgetSlot = (ManifestWidget, Option<RequiresState>);

pub(crate) struct SlotUi {
    pub entry: String,
    pub nav: Vec<NavSlot>,
    pub widgets: Vec<WidgetSlot>,
    pub boot: bool,
    /// The module's gate, if it declares a feature.
    pub gate: Option<RequiresState>,
}

impl SlotUi {
    pub(crate) fn booted(mut self, boot: bool) -> Self {
        self.boot = boot;
        self
    }
}

pub(crate) struct ManifestSlot {
    pub id: &'static str,
    pub mount: String,
    pub ui: Option<SlotUi>,
    /// Read edges → wired, fixed at boot.
    pub wired: BTreeMap<String, bool>,
}

impl ManifestState {
    /// Evaluate each surface's (and gated nav entry's) state with the SAME
    /// decision the gates make for a GET carrying these request extensions.
    /// `org`: where the caller acts (`?org=`, membership-verified), as for
    /// the gate. A failed membership lookup fails the request (closed).
    pub(crate) async fn render(
        &self,
        extensions: &http::Extensions,
        org: &OrgContext,
    ) -> anyhow::Result<ManifestDoc> {
        async fn state(
            gate: Option<&RequiresState>,
            extensions: &http::Extensions,
            org: &OrgContext,
        ) -> anyhow::Result<UiState> {
            let Some(st) = gate else {
                return Ok(UiState::Enabled);
            };
            match gate_decision(st, extensions, &http::Method::GET, org).await {
                Ok(()) => Ok(UiState::Enabled),
                Err(GateError::Refused(_)) => Ok(UiState::Locked),
                Err(GateError::Lookup(err)) => Err(err),
            }
        }
        let mut modules = Vec::with_capacity(self.modules.len());
        for m in &self.modules {
            let ui = match &m.ui {
                None => None,
                Some(slot) => {
                    let module_state = state(slot.gate.as_ref(), extensions, org).await?;
                    // An item is locked when its module is, else by its own gate.
                    // A child is locked when its parent is, else by its own gate.
                    let mut entries = Vec::with_capacity(slot.nav.len());
                    for s in &slot.nav {
                        let mut n = s.nav.clone();
                        n.state = match module_state {
                            UiState::Locked => UiState::Locked,
                            UiState::Enabled => state(s.gate.as_ref(), extensions, org).await?,
                        };
                        for (c, child_gate) in &s.children {
                            let mut c = c.clone();
                            c.state = match n.state {
                                UiState::Locked => UiState::Locked,
                                UiState::Enabled => {
                                    state(child_gate.as_ref(), extensions, org).await?
                                }
                            };
                            n.children.push(c);
                        }
                        entries.push(n);
                    }
                    let mut widgets = Vec::with_capacity(slot.widgets.len());
                    for (w, widget_gate) in &slot.widgets {
                        let mut w = w.clone();
                        w.state = match module_state {
                            UiState::Locked => UiState::Locked,
                            UiState::Enabled => {
                                state(widget_gate.as_ref(), extensions, org).await?
                            }
                        };
                        widgets.push(w);
                    }
                    Some(ManifestUi {
                        entry: slot.entry.clone(),
                        nav: entries,
                        state: module_state,
                        widgets,
                        boot: slot.boot,
                    })
                }
            };
            modules.push(ManifestModule {
                id: m.id.to_string(),
                mount: m.mount.clone(),
                ui,
                wired: m.wired.clone(),
            });
        }
        Ok(ManifestDoc {
            shared: self.shared.clone(),
            modules,
        })
    }
}
