//! Schedules as the host holds them: erased at registration, then resolved
//! against the module's config (the reserved `schedules` key) at build.

use crate::ModuleCtx;
use std::sync::Arc;

use super::{RunFuture, Schedule, Timing};
use crate::host::AppCtx;
use crate::module::{Module, ModuleRuntime};

/// Names compare case-insensitively with `-` ≡ `_` (env spells only `_`).
fn normalize(name: &str) -> String {
    name.to_lowercase().replace('-', "_")
}

/// Type-erased schedule (host-internal), keyed off the module runtime.
pub(crate) struct ErasedSchedule {
    pub(crate) name: &'static str,
    /// Code default; replaced by a config override at build.
    pub(crate) spec: String,
    pub(crate) invalid: Option<String>,
    pub(crate) producers: Vec<&'static str>,
    pub(crate) run: Arc<dyn Fn(Arc<ModuleRuntime>, AppCtx) -> RunFuture + Send + Sync>,
}

pub(crate) fn erase<M: Module>(s: Schedule<M>) -> ErasedSchedule {
    let run = s.run;
    ErasedSchedule {
        name: s.name,
        spec: s.timing,
        invalid: s.invalid,
        producers: s.producers,
        run: Arc::new(move |rt, ctx| run(ModuleCtx::<M>::__from_runtime(rt), ctx)),
    }
}

/// A schedule ready to run: resolved timing plus its module's runtime.
#[derive(Clone)]
pub(crate) struct Resolved {
    pub(crate) module: &'static str,
    pub(crate) name: &'static str,
    pub(crate) timing: Timing,
    /// Subjects that must be wired; the host drops an unwired schedule.
    pub(crate) producers: Vec<&'static str>,
    pub(crate) rt: Arc<ModuleRuntime>,
    pub(crate) run: Arc<dyn Fn(Arc<ModuleRuntime>, AppCtx) -> RunFuture + Send + Sync>,
}

/// A declared schedule left unregistered: a producer it requires is unwired
/// (optional wiring). It never fires, and `run-schedule` names why.
#[derive(Clone)]
pub(crate) struct UnwiredSchedule {
    pub(crate) module: &'static str,
    pub(crate) name: &'static str,
    /// The required subjects no producer reaches.
    pub(crate) missing: Vec<&'static str>,
}

/// Take the reserved `schedules` key out of a module's config section (the
/// module's own `Config` never sees it) and apply it to that module's
/// schedules, validating every spec — code defaults included — at boot.
pub(crate) fn resolve(
    module: &'static str,
    section: &mut Option<serde_json::Value>,
    schedules: Vec<ErasedSchedule>,
    rt: &Arc<ModuleRuntime>,
) -> anyhow::Result<Vec<Resolved>> {
    let overrides = match section.as_mut() {
        Some(serde_json::Value::Object(map)) => map.remove("schedules"),
        _ => None,
    };
    let mut seen = std::collections::HashSet::new();
    for s in &schedules {
        if let Some(e) = &s.invalid {
            anyhow::bail!("module '{module}' schedule '{}': {e}", s.name);
        }
        anyhow::ensure!(
            seen.insert(normalize(s.name)),
            "module '{module}' declares schedule '{}' twice",
            s.name
        );
    }
    let mut specs: Vec<String> = schedules.iter().map(|s| s.spec.clone()).collect();
    if let Some(overrides) = overrides {
        let serde_json::Value::Object(map) = overrides else {
            anyhow::bail!("config for module '{module}': `schedules` must be a table");
        };
        for (key, value) in map {
            let idx = schedules
                .iter()
                .position(|s| normalize(s.name) == normalize(&key))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "config for module '{module}': no schedule named '{key}' (declared: {})",
                        schedules
                            .iter()
                            .map(|s| s.name)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })?;
            specs[idx] = match value {
                serde_json::Value::String(s) => s,
                serde_json::Value::Bool(false) => "off".to_string(),
                other => anyhow::bail!(
                    "config for module '{module}': schedule '{key}' must be a cron expression, \
                     '@every …' or 'off', got {other}"
                ),
            };
        }
    }
    schedules
        .into_iter()
        .zip(specs)
        .map(|(s, spec)| {
            let timing = Timing::parse(&spec)
                .map_err(|e| anyhow::anyhow!("module '{module}' schedule '{}': {e}", s.name))?;
            Ok(Resolved {
                module,
                name: s.name,
                timing,
                producers: s.producers,
                rt: rt.clone(),
                run: s.run,
            })
        })
        .collect()
}
