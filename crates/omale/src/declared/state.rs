//! The declared state of one built app: every enabled module with kinds,
//! prepared and ordered, and the `op config` entry points over it.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use super::desired::ModuleDesired;
use super::erase::SpecRow;
use super::reconcile::{KindStat, Run, RunInput, StoodDown};
use super::{Action, Change, ErasedKinds, Mode, Plan, DECLARED_KEY};
use crate::module::ModuleRuntime;

pub(crate) struct DeclaredState {
    modules: Vec<DeclaredModule>,
    /// Registered module ids (the product); references into anything
    /// else stand down.
    product: HashSet<String>,
    /// `[host] declared_generation`: the config's generation, when set.
    generation: Option<i64>,
    /// Per module: whether its last apply (boot, defaults or op) failed:
    /// `omale_declared_apply_failed`.
    failed: std::sync::Mutex<BTreeMap<&'static str, bool>>,
}

/// An enabled module with resource kinds, as the host hands it over.
pub(crate) struct EnabledModule {
    pub(crate) name: &'static str,
    pub(crate) kinds: Arc<dyn ErasedKinds>,
    pub(crate) rt: Arc<ModuleRuntime>,
}

struct DeclaredModule {
    name: &'static str,
    kinds: Arc<dyn ErasedKinds>,
    rt: Arc<ModuleRuntime>,
    desired: ModuleDesired,
}

impl DeclaredState {
    /// Prepare each enabled module's resources (config is bound now), check
    /// each kind's set rules, and order modules, referenced ones first.
    pub(crate) fn build(
        mut desired: BTreeMap<&'static str, ModuleDesired>,
        enabled: Vec<EnabledModule>,
        product: HashSet<String>,
        generation: Option<i64>,
    ) -> anyhow::Result<Self> {
        let mut modules = Vec::new();
        for EnabledModule { name, kinds, rt } in enabled {
            let mut d = desired.remove(name).unwrap_or_default();
            for r in &mut d.resources {
                r.spec = kinds.prepare(&rt, r).map_err(|e| {
                    anyhow::anyhow!(
                        "{}: {name}.{DECLARED_KEY}.{}.{}: {e}",
                        r.origin,
                        r.kind,
                        r.key
                    )
                })?;
            }
            kinds.check_all(&d.resources).map_err(|(kind, e)| {
                anyhow::anyhow!(
                    "{}: {name}.{DECLARED_KEY}.{kind}: {e}",
                    origins(&d.resources, &kind)
                )
            })?;
            modules.push(DeclaredModule {
                name,
                kinds,
                rt,
                desired: d,
            });
        }
        // Stable topological order over cross-module references
        // (registration order breaks ties; a cycle keeps registration
        // order for what remains).
        let mut ordered: Vec<DeclaredModule> = Vec::new();
        while !modules.is_empty() {
            let names: HashSet<&str> = modules.iter().map(|m| m.name).collect();
            let ready = modules
                .iter()
                .position(|m| {
                    m.desired.resources.iter().all(|r| {
                        r.refs
                            .iter()
                            .all(|rf| rf.module == m.name || !names.contains(rf.module.as_str()))
                    })
                })
                .unwrap_or(0);
            ordered.push(modules.remove(ready));
        }
        Ok(Self {
            modules: ordered,
            product,
            generation,
            failed: Default::default(),
        })
    }

    fn selected(&self, module: Option<&str>) -> anyhow::Result<Vec<&DeclaredModule>> {
        if let Some(m) = module {
            anyhow::ensure!(
                self.modules.iter().any(|d| d.name == m),
                "module '{m}' declares no resource kinds here (with kinds: {})",
                self.modules
                    .iter()
                    .map(|d| d.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        Ok(self
            .modules
            .iter()
            .filter(|d| module.is_none_or(|m| m == d.name))
            .collect())
    }

    /// Plan or apply. Boot modes (`Apply { boot: true }`, `Defaults`) never
    /// fail the boot on a module: a module whose apply fails (a clash with
    /// a UI-made row, a row still in use) is rolled back, logged and
    /// counted in `omale_declared_apply_failed`, and the host keeps serving;
    /// one that stands down (config missing or older) is logged.
    pub(crate) async fn run(
        &self,
        module: Option<&str>,
        kind: Option<&str>,
        mode: Mode,
    ) -> anyhow::Result<Plan> {
        let mut plan = Plan::default();
        for d in self.selected(module)? {
            if let Some(k) = kind {
                ensure_kind(d, k)?;
            }
            if !d.rt.provisioned {
                anyhow::ensure!(
                    matches!(mode, Mode::Plan { .. }),
                    "module '{}' is not provisioned",
                    d.name
                );
                plan.notes.push(format!(
                    "{}: not provisioned yet: all declared resources would be created",
                    d.name
                ));
                plan.changes
                    .extend(unprovisioned(d).filter(|c| kind.is_none_or(|k| k == c.kind)));
                continue;
            }
            let res = d.kinds.run(d.rt.clone(), self.input(d, mode)).await;
            let Some(run) = self.outcome(d.name, mode, res)? else {
                continue;
            };
            plan.notes.extend(run.notes);
            plan.changes.extend(
                run.changes
                    .into_iter()
                    .filter(|c| kind.is_none_or(|k| k == c.kind)),
            );
        }
        Ok(plan)
    }

    fn input<'a>(&'a self, d: &'a DeclaredModule, mode: Mode) -> RunInput<'a> {
        RunInput {
            desired: &d.desired,
            mode,
            product: &self.product,
            generation: self.generation,
        }
    }

    /// Records a module's result; `None` when a boot skips the module
    /// instead of failing.
    fn outcome(
        &self,
        module: &'static str,
        mode: Mode,
        res: anyhow::Result<Run>,
    ) -> anyhow::Result<Option<Run>> {
        let boot = matches!(mode, Mode::Apply { boot: true } | Mode::Defaults);
        match res {
            Ok(run) => {
                if !matches!(mode, Mode::Plan { .. }) {
                    self.set_failed(module, false);
                }
                Ok(Some(run))
            }
            Err(e) if !boot => {
                if !e.is::<StoodDown>() {
                    self.set_failed(module, true);
                    return Err(anyhow::anyhow!("module '{module}': {e:#}"));
                }
                Err(e)
            }
            Err(e) => {
                self.skip_at_boot(module, e);
                Ok(None)
            }
        }
    }

    fn skip_at_boot(&self, module: &'static str, e: anyhow::Error) {
        if e.is::<StoodDown>() {
            tracing::warn!(module, "declared resources: {e}");
            return;
        }
        self.set_failed(module, true);
        log_boot_failure(module, &e);
    }

    fn set_failed(&self, module: &'static str, failed: bool) {
        if let Ok(mut f) = self.failed.lock() {
            f.insert(module, failed);
        }
    }

    /// (module, last apply failed) for every module with kinds.
    pub(crate) fn failures(&self) -> Vec<(&'static str, bool)> {
        let f = self.failed.lock().map(|f| f.clone()).unwrap_or_default();
        self.modules
            .iter()
            .map(|d| (d.name, f.get(d.name).copied().unwrap_or(false)))
            .collect()
    }

    /// Every kind's counts: a plan without previews, rolled back.
    pub(crate) async fn probe(&self) -> anyhow::Result<Vec<KindStat>> {
        let mut out = Vec::new();
        for d in self.modules.iter().filter(|d| d.rt.provisioned) {
            let input = self.input(d, Mode::Plan { previews: false });
            let run = d.kinds.run(d.rt.clone(), input).await?;
            out.extend(run.stats);
        }
        Ok(out)
    }

    /// TOML ready to paste into a config file (`[module.declared.kind.key]`).
    pub(crate) async fn export(
        &self,
        module: Option<&str>,
        kind: Option<&str>,
        include_managed: bool,
    ) -> anyhow::Result<String> {
        let mut root = toml::Table::new();
        for d in self
            .selected(module)?
            .into_iter()
            .filter(|d| d.rt.provisioned)
        {
            let rows = d
                .kinds
                .export(d.rt.clone(), kind, include_managed, &self.product)
                .await?;
            for SpecRow { kind, key, spec } in rows {
                let Some(toml::Value::Table(spec)) = to_toml(spec) else {
                    anyhow::bail!("{}:{kind}/{key}: a spec must serialize to a table", d.name);
                };
                sub(sub(sub(&mut root, d.name), DECLARED_KEY), kind)
                    .insert(key, toml::Value::Table(spec));
            }
        }
        if root.is_empty() {
            return Ok(String::new());
        }
        Ok(toml::to_string(&root)?)
    }
}

/// A rule over a kind's whole set cannot point at one resource; its error
/// names every source declaring that kind.
fn origins(resources: &[super::desired::Resource], kind: &str) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for r in resources.iter().filter(|r| r.kind == kind) {
        if !seen.contains(&r.origin.as_str()) {
            seen.push(&r.origin);
        }
    }
    seen.join(", ")
}

/// Nothing exists to diff against: every declared resource is a creation.
fn unprovisioned(d: &DeclaredModule) -> impl Iterator<Item = Change> + '_ {
    d.desired.resources.iter().map(|r| Change {
        module: d.name.to_string(),
        kind: r.kind.clone(),
        key: r.key.clone(),
        action: Action::Create,
        drift: false,
        origin: Some(r.origin.clone()),
        notes: Vec::new(),
        diff: Vec::new(),
        error: None,
    })
}

fn log_boot_failure(module: &str, e: &anyhow::Error) {
    tracing::error!(
        module,
        error = %format!("{e:#}"),
        "declared resources: applying at boot failed; module rolled back, \
         serving on; `op config plan` shows what fails"
    );
}

fn ensure_kind(d: &DeclaredModule, k: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        d.kinds.names().contains(&k),
        "module '{}' has no resource kind '{k}' (kinds: {})",
        d.name,
        d.kinds.names().join(", ")
    );
    Ok(())
}

fn sub<'t>(t: &'t mut toml::Table, name: &str) -> &'t mut toml::Table {
    match t
        .entry(name.to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
    {
        toml::Value::Table(t) => t,
        _ => unreachable!("only tables are inserted"),
    }
}

/// JSON → TOML, dropping nulls (TOML has none: an absent key is the
/// spelling).
fn to_toml(v: Value) -> Option<toml::Value> {
    Some(match v {
        Value::Null => return None,
        Value::Bool(b) => toml::Value::Boolean(b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => toml::Value::Integer(i),
            None => toml::Value::Float(n.as_f64()?),
        },
        Value::String(s) => toml::Value::String(s),
        Value::Array(a) => toml::Value::Array(a.into_iter().filter_map(to_toml).collect()),
        Value::Object(o) => toml::Value::Table(
            o.into_iter()
                .filter_map(|(k, v)| to_toml(v).map(|v| (k, v)))
                .collect(),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_drops_nulls() {
        let v = serde_json::json!({"a": null, "b": [1, null, "x"], "c": {"d": 1.5}});
        let t = to_toml(v).unwrap();
        assert_eq!(
            t.to_string(),
            toml::Value::try_from(serde_json::json!({"b": [1, "x"], "c": {"d": 1.5}}))
                .unwrap()
                .to_string()
        );
    }
}
