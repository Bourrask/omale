//! The reconciler: one module's plan or apply, in one transaction under
//! the module's advisory lock, through the kinds' own create / update /
//! delete.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use super::desired::{KindOptions, ModuleDesired, Resource};
use super::erase::{DynKind, TypedKinds};
use super::plan::diff_into;
use super::{Action, Change, KindCx, ORIGIN_DEFAULTS};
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

/// A managed resource no longer declared, planned for removal. Removals run
/// after every create/update, in reverse kind order: a list stops naming a
/// tag before the tag goes.
struct Removal {
    /// Index of its kind in declaration order.
    kind: usize,
    key: String,
    action: Action,
    /// The kind still reads it from the database.
    exists: bool,
    /// Index of its entry in the run's changes.
    change: usize,
    /// A product default no longer declared, deleted while untouched — kept
    /// as UI-made when the kind refuses the delete.
    soft: bool,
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
        desired: &ModuleDesired,
        mode: Mode,
        product: &HashSet<String>,
        generation: Option<i64>,
    ) -> anyhow::Result<Run> {
        let module = rt.module_name();
        let mc = ModuleCtx::<M>::__from_runtime(rt.clone());
        let mut tx = mc.tx_read_write().await?;
        let state = lock_and_read_state(&mut tx, rt.schema()).await?;
        let notes = match standing(&mut tx, module, desired, &state, mode, generation).await? {
            Standing::Proceed(notes) => notes,
            Standing::Refuse(e) => {
                tx.rollback().await?;
                return Err(e);
            }
        };

        let mut r = Reconciler {
            module,
            kinds: &self.kinds,
            cx: KindCx { mc: &mc, product },
            tx,
            mode,
            changes: Vec::new(),
        };
        let mut stats = Vec::new();
        let mut removals = Vec::new();
        for (idx, kind) in self.kinds.iter().enumerate() {
            stats.push(
                r.reconcile_kind(idx, kind.as_ref(), desired, &state, &mut removals)
                    .await?,
            );
        }
        if r.execute() && mode != (Mode::Apply { boot: true }) && mode != Mode::Defaults {
            r.remove(removals).await?;
        }
        let Reconciler { tx, changes, .. } = r;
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
    desired: &ModuleDesired,
    state: &[StateRow],
    mode: Mode,
    generation: Option<i64>,
) -> anyhow::Result<Standing> {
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

struct Reconciler<'a, M: Module> {
    module: &'static str,
    kinds: &'a [Box<dyn DynKind<M>>],
    cx: KindCx<'a, M>,
    tx: ModuleTx<'static, M>,
    mode: Mode,
    changes: Vec<Change>,
}

impl<M: Module> Reconciler<'_, M> {
    /// A plan: every change runs in a savepoint and is rolled back.
    fn dry(&self) -> bool {
        matches!(self.mode, Mode::Plan { .. })
    }

    /// The kinds are called — every mode but the metrics probe's plan.
    fn execute(&self) -> bool {
        !matches!(self.mode, Mode::Plan { previews: false })
    }

    /// One kind: apply what is declared, plan what is no longer (removals
    /// run later, see [`Removal`]), count.
    async fn reconcile_kind(
        &mut self,
        idx: usize,
        kind: &dyn DynKind<M>,
        desired: &ModuleDesired,
        state: &[StateRow],
        removals: &mut Vec<Removal>,
    ) -> anyhow::Result<KindStat> {
        let name = kind.name();
        let current: BTreeMap<String, Value> = kind
            .read(&self.cx, &mut self.tx)
            .await?
            .into_iter()
            .collect();
        let managed: BTreeMap<&str, &StateRow> = state
            .iter()
            .filter(|s| s.kind == name)
            .map(|s| (s.key.as_str(), s))
            .collect();
        let options = desired.options.get(name).copied().unwrap_or_default();
        let wanted: Vec<&Resource> = desired
            .resources
            .iter()
            .filter(|r| r.kind == name)
            .collect();
        let wanted_keys: HashSet<&str> = wanted.iter().map(|r| r.key.as_str()).collect();
        let drifted = managed
            .values()
            .filter(|s| current.get(&s.key) != Some(&s.spec))
            .count();
        let mut pending = 0;

        for r in wanted {
            if self.apply_declared(kind, r, &current, &managed).await? {
                pending += 1;
            }
        }

        if self.mode != Mode::Defaults {
            for (key, st) in &managed {
                if wanted_keys.contains(key) {
                    continue;
                }
                pending += 1;
                removals.push(self.plan_removal(idx, name, key, st, &current, options));
            }
        }
        Ok(KindStat {
            module: self.module,
            kind: name.to_string(),
            managed: managed.len(),
            drifted,
            pending,
        })
    }

    /// One declared resource: create, adopt, update or leave it, record it
    /// as managed. Returns whether it is a pending change.
    async fn apply_declared(
        &mut self,
        kind: &dyn DynKind<M>,
        r: &Resource,
        current: &BTreeMap<String, Value>,
        managed: &BTreeMap<&str, &StateRow>,
    ) -> anyhow::Result<bool> {
        let (module, name, mode) = (self.module, kind.name(), self.mode);
        let (dry, execute) = (self.dry(), self.execute());
        let st = managed.get(r.key.as_str()).copied();
        let cur = current.get(&r.key);
        let drift = st.is_some_and(|s| cur != Some(&s.spec));
        let action = match (cur, st) {
            (None, _) => Action::Create,
            (Some(_), None) => Action::Adopt,
            (Some(c), Some(_)) if *c != r.spec => Action::Update,
            // Equal in the database. Bookkeeping may still differ (a
            // prune flag, an origin, files edited to match a manual
            // change): apply records it without calling the kind.
            (Some(_), Some(_)) => Action::Unchanged,
        };
        if mode == Mode::Defaults {
            let by_defaults = st.is_some_and(|s| s.origin == ORIGIN_DEFAULTS);
            let allowed = r.origin == ORIGIN_DEFAULTS
                && match action {
                    Action::Create => st.is_none(),
                    Action::Update => by_defaults && !drift,
                    Action::Unchanged => by_defaults,
                    _ => false,
                };
            if !allowed {
                return Ok(false);
            }
        }
        let mut notes: Vec<String> = r
            .refs
            .iter()
            .filter(|rf| !self.cx.product.contains(&rf.module))
            .map(|rf| {
                format!(
                    "stands down: {rf} ('{}' is not part of this product)",
                    rf.module
                )
            })
            .collect();
        let mut diff = Vec::new();
        if matches!(action, Action::Update | Action::Adopt) {
            diff_into("", cur, Some(&r.spec), &mut diff);
        }
        if action == Action::Adopt && !diff.is_empty() {
            notes.push("differs from the declaration: updated on adopt".into());
        }
        let pending = action != Action::Unchanged;
        let mut error = None;
        // The dry run describes the state before this change.
        if mode == (Mode::Plan { previews: true }) && action != Action::Unchanged {
            savepoint(&mut self.tx).await?;
            let res = kind.preview(&self.cx, &mut self.tx, &r.key, &r.spec).await;
            settle(&mut self.tx, res.is_ok()).await?;
            match res {
                Ok(Some(n)) => notes.push(n),
                Ok(None) => {}
                Err(e) => notes.push(format!("preview failed: {e:#}")),
            }
        }
        if execute {
            if dry {
                savepoint(&mut self.tx).await?;
            }
            let mut res = match action {
                Action::Create => kind.create(&self.cx, &mut self.tx, &r.key, &r.spec).await,
                // Adopt always goes through the kind: module-side
                // state tied to being declared gets set.
                Action::Update | Action::Adopt => {
                    kind.update(&self.cx, &mut self.tx, &r.key, &r.spec).await
                }
                _ => Ok(()),
            };
            if res.is_ok() {
                res = sqlx::query(
                    "INSERT INTO _omale_declared (kind, key, spec, prune, origin) \
                     VALUES ($1, $2, $3, $4, $5) \
                     ON CONFLICT (kind, key) DO UPDATE \
                       SET spec = $3, prune = $4, origin = $5, applied_at = now() \
                     WHERE (_omale_declared.spec, _omale_declared.prune, \
                            _omale_declared.origin) \
                           IS DISTINCT FROM ($3, $4, $5)",
                )
                .bind(name)
                .bind(&r.key)
                .bind(&r.spec)
                .bind(r.prune)
                .bind(&r.origin)
                .execute(self.tx.conn())
                .await
                .map(|_| ())
                .map_err(Into::into);
            }
            if dry {
                settle(&mut self.tx, res.is_ok()).await?;
            }
            match res {
                Ok(()) => {}
                Err(e) if dry => error = Some(format!("{e:#}")),
                Err(e) => {
                    return Err(e.context(format!("{module}:{name}/{}", r.key)));
                }
            }
        }
        self.changes.push(Change {
            module: module.to_string(),
            kind: name.to_string(),
            key: r.key.clone(),
            action,
            drift,
            origin: Some(r.origin.clone()),
            notes,
            diff,
            error,
        });
        Ok(pending)
    }

    /// A managed resource no longer declared: orphan it, or delete it when
    /// pruned (or an untouched product default). Recorded as a change now,
    /// carried out by [`Self::remove`].
    fn plan_removal(
        &mut self,
        idx: usize,
        name: &str,
        key: &str,
        st: &StateRow,
        current: &BTreeMap<String, Value>,
        options: KindOptions,
    ) -> Removal {
        let exists = current.contains_key(key);
        let drifted = current.get(key) != Some(&st.spec);
        let pruned = options.prune || st.prune;
        // A product default no longer declared (dropped from the
        // code, or `defaults = false`) goes while untouched — it was
        // never anyone's data. Edited, it is orphaned like any other.
        let soft = !pruned && st.origin == ORIGIN_DEFAULTS && !drifted;
        let action = if pruned || soft {
            Action::Delete
        } else {
            Action::Orphan
        };
        let mut notes = Vec::new();
        if soft {
            notes.push("a product default no longer declared: deleted while untouched".into());
        }
        if self.mode == (Mode::Apply { boot: true }) {
            notes.push("deferred: a boot apply never removes — run `op config apply`".into());
        }
        let removal = Removal {
            kind: idx,
            key: key.to_string(),
            action,
            exists,
            change: self.changes.len(),
            soft,
        };
        self.changes.push(Change {
            module: self.module.to_string(),
            kind: name.to_string(),
            key: key.to_string(),
            action,
            drift: drifted,
            origin: None,
            notes,
            diff: Vec::new(),
            error: None,
        });
        removal
    }

    async fn remove(&mut self, mut removals: Vec<Removal>) -> anyhow::Result<()> {
        let (module, dry) = (self.module, self.dry());
        removals.sort_by_key(|r| std::cmp::Reverse(r.kind));
        for Removal {
            kind: idx,
            key,
            action,
            exists,
            change: ci,
            soft,
        } in removals
        {
            let kind = &self.kinds[idx];
            let sp = dry || soft;
            if sp {
                savepoint(&mut self.tx).await?;
            }
            let mut res = if action == Action::Delete && exists {
                kind.delete(&self.cx, &mut self.tx, &key).await
            } else {
                Ok(())
            };
            if let (Err(e), true) = (&res, soft) {
                // A default still in use (rows referencing it): kept,
                // as a UI-made resource.
                sqlx::query("ROLLBACK TO SAVEPOINT omale_declared")
                    .execute(self.tx.conn())
                    .await?;
                self.changes[ci].action = Action::Orphan;
                self.changes[ci]
                    .notes
                    .push(format!("kept as UI-made (delete refused: {e:#})"));
                res = Ok(());
            }
            if res.is_ok() {
                res = sqlx::query("DELETE FROM _omale_declared WHERE kind = $1 AND key = $2")
                    .bind(kind.name())
                    .bind(&key)
                    .execute(self.tx.conn())
                    .await
                    .map(|_| ())
                    .map_err(Into::into);
            }
            if sp {
                settle(&mut self.tx, res.is_ok()).await?;
            }
            match res {
                Ok(()) => {}
                Err(e) if dry => self.changes[ci].error = Some(format!("{e:#}")),
                Err(e) => return Err(e.context(format!("{module}:{}/{key}", kind.name()))),
            }
        }
        Ok(())
    }
}
