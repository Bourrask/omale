//! The reconciler: one module's plan or apply, in one transaction under
//! the module's advisory lock, through the kinds' own create / update /
//! delete.

mod apply;

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::Value;

use self::apply::Reconciler;
use super::desired::ModuleDesired;
use super::erase::TypedKinds;
use super::{Change, KindCx, ORIGIN_DEFAULTS};
use crate::module::{Module, ModuleCtx, ModuleRuntime, ModuleTx};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Compute, roll back. With `previews`, every change also runs against
    /// the database (in a savepoint: failures are reported, not raised) and
    /// the kinds' dry runs add notes — `op config plan`. Without, only the
    /// diff (the metrics probe).
    Plan { previews: bool },
    /// Reconcile. `boot`: the apply every serving boot runs with `[host]
    /// apply_declared = "boot"` — it never removes (no orphan, no delete:
    /// the booting replica may see stale or missing files), and stands down
    /// when the config is missing or older than the last applied.
    Apply { boot: bool },
    /// The product defaults only, at every boot but the read-only
    /// inspection: create a default nobody made, follow a changed default
    /// while its row is untouched; never adopt, never remove.
    Defaults,
}

/// A module the reconciler left alone on purpose (boot applies): the
/// config is missing or older than the one last applied.
#[derive(Debug)]
pub(crate) struct StoodDown(pub(crate) String);

impl std::fmt::Display for StoodDown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StoodDown {}

/// One kind's counts, for the metrics (`omale_declared_*`).
#[derive(Clone, Debug)]
pub(crate) struct KindStat {
    pub(crate) module: &'static str,
    pub(crate) kind: String,
    /// Resources managed by config.
    pub(crate) managed: usize,
    /// Managed resources changed in the database since their last apply.
    pub(crate) drifted: usize,
    /// Changes an apply would make.
    pub(crate) pending: usize,
}

pub(crate) struct Run {
    pub(crate) changes: Vec<Change>,
    pub(crate) stats: Vec<KindStat>,
    pub(crate) notes: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct StateRow {
    kind: String,
    key: String,
    spec: Value,
    prune: bool,
    origin: String,
}

/// What one module's run reconciles against, and how.
#[derive(Clone, Copy)]
pub(crate) struct RunInput<'a> {
    pub(crate) desired: &'a ModuleDesired,
    pub(crate) mode: Mode,
    /// Registered module ids: references into anything else stand down.
    pub(crate) product: &'a HashSet<String>,
    /// `[host] declared_generation`, when set.
    pub(crate) generation: Option<i64>,
}

async fn savepoint<M: Module>(tx: &mut ModuleTx<'_, M>) -> anyhow::Result<()> {
    sqlx::query("SAVEPOINT omale_declared")
        .execute(tx.conn())
        .await?;
    Ok(())
}

/// Close the savepoint: keep its work (`ok`) or undo it.
async fn settle<M: Module>(tx: &mut ModuleTx<'_, M>, ok: bool) -> anyhow::Result<()> {
    if !ok {
        sqlx::query("ROLLBACK TO SAVEPOINT omale_declared")
            .execute(tx.conn())
            .await?;
    }
    sqlx::query("RELEASE SAVEPOINT omale_declared")
        .execute(tx.conn())
        .await?;
    Ok(())
}

impl<M: Module> TypedKinds<M> {
    pub(super) async fn run_typed(
        &self,
        rt: Arc<ModuleRuntime>,
        input: RunInput<'_>,
    ) -> anyhow::Result<Run> {
        let RunInput {
            desired,
            mode,
            product,
            generation,
        } = input;
        let module = rt.module_name();
        let mc = ModuleCtx::<M>::__from_runtime(rt.clone());
        let mut tx = mc.tx_read_write().await?;
        let state = lock_and_read_state(&mut tx, rt.schema()).await?;
        let notes = match standing(&mut tx, module, &input, &state).await? {
            Standing::Proceed(notes) => notes,
            Standing::Refuse(e) => {
                tx.rollback().await?;
                return Err(e);
            }
        };

        let mut r = Reconciler::new(module, &self.kinds, KindCx { mc: &mc, product }, tx, mode);
        let mut stats = Vec::new();
        for (idx, kind) in self.kinds.iter().enumerate() {
            stats.push(
                r.reconcile_kind(idx, kind.as_ref(), desired, &state)
                    .await?,
            );
        }
        if r.execute() && mode != (Mode::Apply { boot: true }) && mode != Mode::Defaults {
            r.remove().await?;
        }
        let (tx, changes) = r.into_parts();
        finish(tx, mode, generation).await?;
        Ok(Run {
            changes,
            stats,
            notes,
        })
    }
}

/// One reconciler per module at a time, across replicas: a plan waits for a
/// running apply too and never reports a half-applied state.
async fn lock_and_read_state<M: Module>(
    tx: &mut ModuleTx<'_, M>,
    schema: &str,
) -> anyhow::Result<Vec<StateRow>> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1)::bigint)")
        .bind(format!("omale.declared:{schema}"))
        .execute(tx.conn())
        .await?;
    Ok(
        sqlx::query_as("SELECT kind, key, spec, prune, origin FROM _omale_declared")
            .fetch_all(tx.conn())
            .await?,
    )
}

/// Whether this run may touch the module, with the notes a plan carries.
enum Standing {
    Proceed(Vec<String>),
    /// Leave the module alone: roll back and return this error.
    Refuse(anyhow::Error),
}

async fn standing<M: Module>(
    tx: &mut ModuleTx<'_, M>,
    module: &str,
    input: &RunInput<'_>,
    state: &[StateRow],
) -> anyhow::Result<Standing> {
    let RunInput {
        desired,
        mode,
        generation,
        ..
    } = *input;
    let boot = matches!(mode, Mode::Apply { boot: true } | Mode::Defaults);
    let mut notes = Vec::new();

    // The config went missing (a ConfigMap mounted at the wrong path, an
    // unset OMALE_CONFIG_DIR): nothing declares anything for a module
    // whose resources are managed from files. A boot leaves it alone.
    let from_files = state.iter().filter(|s| s.origin != ORIGIN_DEFAULTS).count();
    if boot && !desired.sourced && from_files > 0 {
        return Ok(Standing::Refuse(
            StoodDown(format!(
                "no config declares anything for module '{module}' while {from_files} of its \
                 resources are managed from config files (config missing?) — left alone; \
                 `op config plan` shows the difference"
            ))
            .into(),
        ));
    }
    // Files older than the last applied ones never overwrite them (an
    // old pod restarting mid-rollout).
    let stored: Option<i64> =
        sqlx::query_scalar("SELECT generation FROM _omale_declared_generation")
            .fetch_optional(tx.conn())
            .await?;
    if let (Some(files), Some(db)) = (generation, stored) {
        if db > files && mode != Mode::Defaults {
            let msg = format!(
                "module '{module}': the config files are generation {files}, the database \
                 was last applied from generation {db} — an apply refuses to go back (raise \
                 [host] declared_generation)"
            );
            match mode {
                Mode::Apply { boot: false } => {
                    return Ok(Standing::Refuse(anyhow::Error::msg(msg)));
                }
                Mode::Apply { boot: true } => {
                    return Ok(Standing::Refuse(StoodDown(msg).into()));
                }
                _ => notes.push(msg),
            }
        }
    }
    Ok(Standing::Proceed(notes))
}

/// A plan rolls back; an apply records the config generation it applied,
/// then commits.
async fn finish<M: Module>(
    mut tx: ModuleTx<'static, M>,
    mode: Mode,
    generation: Option<i64>,
) -> anyhow::Result<()> {
    match mode {
        Mode::Plan { .. } => tx.rollback().await?,
        _ => {
            if let (Mode::Apply { .. }, Some(g)) = (mode, generation) {
                sqlx::query(
                    "INSERT INTO _omale_declared_generation (id, generation) VALUES (true, $1) \
                     ON CONFLICT (id) DO UPDATE \
                       SET generation = GREATEST(_omale_declared_generation.generation, $1)",
                )
                .bind(g)
                .execute(tx.conn())
                .await?;
            }
            tx.commit().await?;
        }
    }
    Ok(())
}
