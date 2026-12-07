//! Declared resources at boot: prepared against each module's bound config,
//! product defaults written, and optionally applied.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::config::{ApplyDeclared, HostSettings};
use crate::declared::{DeclaredState, EnabledModule, Mode, ModuleDesired};

/// A kind refusing its config fails the boot. Product defaults are written
/// here, by the host, at every boot but an inspection; modules never seed
/// the framework's bookkeeping themselves.
pub(super) async fn prepare(
    desired: BTreeMap<&'static str, ModuleDesired>,
    enabled: Vec<EnabledModule>,
    module_names: &[&'static str],
    settings: &HostSettings,
    inspect: bool,
) -> anyhow::Result<Arc<DeclaredState>> {
    let declared = Arc::new(DeclaredState::build(
        desired,
        enabled,
        module_names.iter().map(|m| m.to_string()).collect(),
        settings.declared_generation.map(|g| g as i64),
    )?);
    if !inspect {
        let plan = declared.run(None, None, Mode::Defaults).await?;
        let pending = plan.pending().count();
        if pending > 0 {
            tracing::info!(changes = pending, plan = %plan.render(), "declared product defaults written");
        }
    }
    Ok(declared)
}

/// Runs after replica bootstrap: kinds reading replicas (a dry-run count, a
/// rule over replicated facts) see them.
pub(super) async fn apply_at_boot(
    declared: &DeclaredState,
    settings: &HostSettings,
    op_mode: bool,
) -> anyhow::Result<()> {
    if settings.apply_declared != ApplyDeclared::Boot || op_mode {
        return Ok(());
    }
    let plan = declared
        .run(None, None, Mode::Apply { boot: true })
        .await
        .map_err(|e| anyhow::anyhow!("applying declared resources at boot: {e:#}"))?;
    let pending = plan.pending().count();
    if pending > 0 {
        tracing::info!(changes = pending, plan = %plan.render(), "declared resources applied");
    }
    Ok(())
}
