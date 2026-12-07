//! The manifest slots of one module's surfaces, validated at boot: a bad
//! nav or widget declaration fails before any request.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::bind::ModuleGates;
use crate::entitlement::{Requirements, RequiresState};
use crate::frontend::{
    validate_boot, validate_nav, validate_widgets, ManifestNav, ManifestSlot, ManifestWidget, Nav,
    NavEntry, NavSlot, SlotUi, SurfaceKind, UiState, UiSurface, WidgetSlot,
};
use crate::host::register::PendingModule;

/// (user slot, operator slot).
pub(super) fn module_slots(
    m: &PendingModule,
    gates: &ModuleGates,
    gate: &Option<RequiresState>,
) -> anyhow::Result<(ManifestSlot, ManifestSlot)> {
    // The gate answers every route of an unwired module with the typed 404,
    // and the manifests list no UI for it either.
    let module_unwired = !gates.wiring.missing(&m.requirements.producers).is_empty();
    validate_nav(m.name, &m.nav, m.frontend.as_ref(), &m.nav_requires)?;
    let (nav_gates, hidden_nav) = nav_requirement_gates(m, gates)?;
    let mount = if m.mount_at_root {
        "/".to_string()
    } else {
        format!("/{}", m.name)
    };
    validate_widgets(m.name, &m.widgets, m.frontend.as_ref())?;
    validate_boot(m.name, &m.boot_surfaces, m.frontend.as_ref())?;
    // Lets UIs hide links and columns whose producer is absent.
    let wired: BTreeMap<String, bool> = m
        .consumer_meta
        .iter()
        .map(|c| (c.name.to_string(), gates.wiring.is_wired(c.name)))
        .collect();
    let surface_gates = SurfaceGates {
        module: gate,
        nav: &nav_gates,
        hidden_nav: &hidden_nav,
    };
    let slot_ctx = SlotCtx {
        module: m.name,
        mount: &mount,
        gates: surface_gates,
    };
    let surface_ui = |kind: SurfaceKind| -> anyhow::Result<Option<SlotUi>> {
        let (label, surface) = match kind {
            SurfaceKind::User => ("user", m.frontend.as_ref().and_then(|f| f.user.as_ref())),
            SurfaceKind::Operator => (
                "operator",
                m.frontend.as_ref().and_then(|f| f.operator.as_ref()),
            ),
        };
        let listed = if module_unwired { None } else { surface };
        Ok(manifest_ui(
            slot_ctx,
            label,
            listed,
            widget_slots(m, gates, kind),
            &nav_meta(m, gates, surface_gates, kind),
        )?
        .map(|ui| ui.booted(m.boot_surfaces.contains(&kind))))
    };
    let user = ManifestSlot {
        id: m.name,
        mount: mount.clone(),
        wired: wired.clone(),
        ui: surface_ui(SurfaceKind::User)?,
    };
    let operator = ManifestSlot {
        id: m.name,
        wired,
        ui: surface_ui(SurfaceKind::Operator)?,
        mount,
    };
    Ok((user, operator))
}

/// Keyed by nav path, plus the paths an unwired producer requirement hides.
/// Naming no declared nav entry fails the boot.
fn nav_requirement_gates(
    m: &PendingModule,
    gates: &ModuleGates,
) -> anyhow::Result<(HashMap<&'static str, RequiresState>, HashSet<&'static str>)> {
    let user_surface = m.frontend.as_ref().and_then(|f| f.user.as_ref());
    let operator_surface = m.frontend.as_ref().and_then(|f| f.operator.as_ref());
    let mut hidden_nav: HashSet<&'static str> = HashSet::new();
    let nav_gates = m
        .nav_requires
        .iter()
        .map(|(path, req)| {
            if !gates.wiring.missing(&req.producers).is_empty() {
                hidden_nav.insert(*path);
            }
            let declared = [user_surface, operator_surface]
                .into_iter()
                .flatten()
                .any(|s| s.nav.iter().any(|n| n.path == *path))
                || m.nav
                    .iter()
                    .any(|n| n.children.iter().any(|c| c.path == *path));
            anyhow::ensure!(
                declared,
                "module '{}' declares nav_requires for '{path}', which is none of its \
                 nav entries",
                m.name
            );
            Ok((*path, gates.state(req)))
        })
        .collect::<anyhow::Result<_>>()?;
    Ok((nav_gates, hidden_nav))
}

/// A widget whose producer requirement is unwired is left out.
fn widget_slots(m: &PendingModule, gates: &ModuleGates, kind: SurfaceKind) -> Vec<WidgetSlot> {
    m.widgets
        .iter()
        .filter(|w| w.surface == kind)
        .filter(|w| gates.wiring.missing(&w.requires.producers).is_empty())
        .map(|w| {
            let gate = w
                .requires
                .feature_declared()
                .then(|| gates.state(&w.requires));
            let widget = ManifestWidget {
                name: w.name.to_string(),
                feature: w.requires.feature.as_ref().map(|f| f.0.clone()),
                state: UiState::Enabled, // per request
            };
            (widget, gate)
        })
        .collect()
}

fn nav_meta<'a>(
    m: &'a PendingModule,
    gates: &ModuleGates,
    surface: SurfaceGates<'_>,
    kind: SurfaceKind,
) -> Vec<NavMetaSlot<'a>> {
    m.nav
        .iter()
        .filter(|n| n.surface == Some(kind))
        .map(|n| NavMetaSlot {
            nav: n,
            gate: n
                .requires
                .as_ref()
                .and(surface.own_gate(gates, &n.requires, n.path)),
            hidden: surface.hidden(gates, &n.requires, n.path),
            children: n
                .children
                .iter()
                .map(|c| NavChildSlot {
                    nav: c,
                    gate: surface.own_gate(gates, &c.requires, c.path),
                    hidden: surface.hidden(gates, &c.requires, c.path),
                })
                .collect(),
        })
        .collect()
}

/// `gate` is `None` unless the entry declares `Nav::requires`; a
/// `nav_requires` gate is looked up by path instead.
struct NavMetaSlot<'a> {
    nav: &'a Nav,
    gate: Option<RequiresState>,
    hidden: bool,
    children: Vec<NavChildSlot<'a>>,
}

struct NavChildSlot<'a> {
    nav: &'a Nav,
    gate: Option<RequiresState>,
    hidden: bool,
}

#[derive(Clone, Copy)]
struct SurfaceGates<'a> {
    module: &'a Option<RequiresState>,
    nav: &'a HashMap<&'static str, RequiresState>,
    hidden_nav: &'a HashSet<&'static str>,
}

impl SurfaceGates<'_> {
    /// `Nav::requires` when declared, else the `nav_requires` gate naming the
    /// path.
    fn own_gate(
        &self,
        gates: &ModuleGates,
        req: &Option<Requirements>,
        path: &str,
    ) -> Option<RequiresState> {
        match req {
            Some(r) => r.feature_declared().then(|| gates.state(r)),
            None => self.nav.get(path).cloned(),
        }
    }

    fn hidden(&self, gates: &ModuleGates, req: &Option<Requirements>, path: &str) -> bool {
        self.hidden_nav.contains(path)
            || req
                .as_ref()
                .is_some_and(|r| !gates.wiring.missing(&r.producers).is_empty())
    }
}

/// What every surface of one module shares when its slot is built.
#[derive(Clone, Copy)]
struct SlotCtx<'a> {
    module: &'a str,
    mount: &'a str,
    gates: SurfaceGates<'a>,
}

/// An unresolvable entry fails the boot.
fn manifest_ui(
    ctx: SlotCtx<'_>,
    kind: &str,
    surface: Option<&UiSurface>,
    widgets: Vec<WidgetSlot>,
    meta: &[NavMetaSlot<'_>],
) -> anyhow::Result<Option<SlotUi>> {
    let Some(surface) = surface else {
        return Ok(None);
    };
    let module = ctx.module;
    let file = crate::frontend::resolve_entry(surface).ok_or_else(|| {
        anyhow::anyhow!(
            "module '{module}' declares a {kind} surface whose entry '{}' resolves to no \
             embedded file (neither via .vite/manifest.json nor literally)",
            surface.entry
        )
    })?;
    let entry = format!("{}{file}", crate::frontend::ui_base(module));
    let nav = surface
        .nav
        .iter()
        .filter(|n| !ctx.gates.hidden_nav.contains(n.path))
        .filter_map(|n| nav_slot(ctx, n, meta.iter().find(|x| x.nav.path == n.path)))
        .collect();
    Ok(Some(SlotUi {
        entry,
        nav,
        widgets,
        boot: false,
        gate: ctx.gates.module.clone(),
    }))
}

fn gate_feature(gate: &Option<RequiresState>) -> Option<String> {
    gate.as_ref()
        .and_then(|g| g.requirements.feature.as_ref())
        .map(|f| f.0.clone())
}

/// `None` when the entry's meta hides it.
fn nav_slot(ctx: SlotCtx<'_>, n: &NavEntry, meta: Option<&NavMetaSlot<'_>>) -> Option<NavSlot> {
    if meta.is_some_and(|x| x.hidden) {
        return None;
    }
    let gate = meta
        .and_then(|x| x.gate.clone())
        .or_else(|| ctx.gates.nav.get(n.path).cloned());
    let plain = ManifestNav::plain(n.label, n.path, gate_feature(&gate));
    let (nav, children) = match meta {
        Some(x) => (
            plain.with_meta(x.nav, ctx.mount),
            x.visible_children(ctx.mount),
        ),
        None => (plain, Vec::new()),
    };
    Some(NavSlot {
        nav,
        gate,
        children,
    })
}

impl NavMetaSlot<'_> {
    fn visible_children(&self, mount: &str) -> Vec<(ManifestNav, Option<RequiresState>)> {
        self.children
            .iter()
            .filter(|c| !c.hidden)
            .map(|c| {
                let child = ManifestNav::plain(
                    c.nav.label.unwrap_or_default(),
                    c.nav.path,
                    gate_feature(&c.gate),
                )
                .with_meta(c.nav, mount);
                (child, c.gate.clone())
            })
            .collect()
    }
}
