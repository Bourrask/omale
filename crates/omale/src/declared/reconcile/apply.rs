//! Per-kind reconciliation: apply what is declared, then remove what no
//! longer is.

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use super::{savepoint, settle, KindStat, Mode, StateRow};
use crate::declared::desired::{KindOptions, ModuleDesired, Resource};
use crate::declared::erase::DynKind;
use crate::declared::plan::diff_into;
use crate::declared::{Action, Change, KindCx, ORIGIN_DEFAULTS};
use crate::module::{Module, ModuleTx};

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

/// One kind as the database holds it, read once per run.
struct KindView<'s> {
    idx: usize,
    name: &'static str,
    current: BTreeMap<String, Value>,
    managed: BTreeMap<&'s str, &'s StateRow>,
    options: KindOptions,
}

pub(super) struct Reconciler<'a, M: Module> {
    module: &'static str,
    kinds: &'a [Box<dyn DynKind<M>>],
    cx: KindCx<'a, M>,
    tx: ModuleTx<'static, M>,
    mode: Mode,
    changes: Vec<Change>,
    removals: Vec<Removal>,
}

impl<'a, M: Module> Reconciler<'a, M> {
    pub(super) fn new(
        module: &'static str,
        kinds: &'a [Box<dyn DynKind<M>>],
        cx: KindCx<'a, M>,
        tx: ModuleTx<'static, M>,
        mode: Mode,
    ) -> Self {
        Self {
            module,
            kinds,
            cx,
            tx,
            mode,
            changes: Vec::new(),
            removals: Vec::new(),
        }
    }

    pub(super) fn into_parts(self) -> (ModuleTx<'static, M>, Vec<Change>) {
        (self.tx, self.changes)
    }

    /// A plan: every change runs in a savepoint and is rolled back.
    fn dry(&self) -> bool {
        matches!(self.mode, Mode::Plan { .. })
    }

    /// The kinds are called — every mode but the metrics probe's plan.
    pub(super) fn execute(&self) -> bool {
        !matches!(self.mode, Mode::Plan { previews: false })
    }

    /// One kind: apply what is declared, plan what is no longer (removals
    /// run later, see [`Removal`]), count.
    pub(super) async fn reconcile_kind(
        &mut self,
        idx: usize,
        kind: &dyn DynKind<M>,
        desired: &ModuleDesired,
        state: &[StateRow],
    ) -> anyhow::Result<KindStat> {
        let name = kind.name();
        let view = KindView {
            idx,
            name,
            current: kind
                .read(&self.cx, &mut self.tx)
                .await?
                .into_iter()
                .collect(),
            managed: state
                .iter()
                .filter(|s| s.kind == name)
                .map(|s| (s.key.as_str(), s))
                .collect(),
            options: desired.options.get(name).copied().unwrap_or_default(),
        };
        let wanted: Vec<&Resource> = desired
            .resources
            .iter()
            .filter(|r| r.kind == name)
            .collect();
        let wanted_keys: HashSet<&str> = wanted.iter().map(|r| r.key.as_str()).collect();
        let drifted = view
            .managed
            .values()
            .filter(|s| view.current.get(&s.key) != Some(&s.spec))
            .count();
        let mut pending = 0;

        for r in wanted {
            if self.apply_declared(kind, r, &view).await? {
                pending += 1;
            }
        }

        if self.mode != Mode::Defaults {
            for (key, st) in &view.managed {
                if !wanted_keys.contains(key) {
                    pending += 1;
                    self.plan_removal(&view, key, st);
                }
            }
        }
        Ok(KindStat {
            module: self.module,
            kind: name.to_string(),
            managed: view.managed.len(),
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
        view: &KindView<'_>,
    ) -> anyhow::Result<bool> {
        let st = view.managed.get(r.key.as_str()).copied();
        let cur = view.current.get(&r.key);
        let drift = st.is_some_and(|s| cur != Some(&s.spec));
        let action = classify(cur, st.is_some(), &r.spec);
        if self.mode == Mode::Defaults && !defaults_may(action, st, r, drift) {
            return Ok(false);
        }
        let mut notes = self.stand_down_notes(r);
        let mut diff = Vec::new();
        if matches!(action, Action::Update | Action::Adopt) {
            diff_into("", cur, Some(&r.spec), &mut diff);
        }
        if action == Action::Adopt && !diff.is_empty() {
            notes.push("differs from the declaration: updated on adopt".into());
        }
        // The dry run describes the state before this change.
        if self.mode == (Mode::Plan { previews: true }) && action != Action::Unchanged {
            notes.extend(self.preview(kind, r).await?);
        }
        let error = if self.execute() {
            self.carry_out(kind, r, action).await?
        } else {
            None
        };
        self.changes.push(Change {
            module: self.module.to_string(),
            kind: view.name.to_string(),
            key: r.key.clone(),
            action,
            drift,
            origin: Some(r.origin.clone()),
            notes,
            diff,
            error,
        });
        Ok(action != Action::Unchanged)
    }

    fn stand_down_notes(&self, r: &Resource) -> Vec<String> {
        r.refs
            .iter()
            .filter(|rf| !self.cx.product.contains(&rf.module))
            .map(|rf| {
                format!(
                    "stands down: {rf} ('{}' is not part of this product)",
                    rf.module
                )
            })
            .collect()
    }

    /// The kind's dry-run note, in a savepoint: its work never stays.
    async fn preview(
        &mut self,
        kind: &dyn DynKind<M>,
        r: &Resource,
    ) -> anyhow::Result<Option<String>> {
        savepoint(&mut self.tx).await?;
        let res = kind.preview(&self.cx, &mut self.tx, &r.key, &r.spec).await;
        settle(&mut self.tx, res.is_ok()).await?;
        Ok(match res {
            Ok(note) => note,
            Err(e) => Some(format!("preview failed: {e:#}")),
        })
    }

    /// Calls the kind and records the resource as managed. A plan keeps the
    /// failure as the change's error (`Some`); an apply fails with it.
    async fn carry_out(
        &mut self,
        kind: &dyn DynKind<M>,
        r: &Resource,
        action: Action,
    ) -> anyhow::Result<Option<String>> {
        let dry = self.dry();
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
            res = self.record_managed(kind.name(), r).await;
        }
        if dry {
            settle(&mut self.tx, res.is_ok()).await?;
        }
        match res {
            Ok(()) => Ok(None),
            Err(e) if dry => Ok(Some(format!("{e:#}"))),
            Err(e) => Err(e.context(format!("{}:{}/{}", self.module, kind.name(), r.key))),
        }
    }

    async fn record_managed(&mut self, name: &str, r: &Resource) -> anyhow::Result<()> {
        sqlx::query(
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
        .await?;
        Ok(())
    }

    /// A managed resource no longer declared: orphan it, or delete it when
    /// pruned (or an untouched product default). Recorded as a change now,
    /// carried out by [`Self::remove`].
    fn plan_removal(&mut self, view: &KindView<'_>, key: &str, st: &StateRow) {
        let exists = view.current.contains_key(key);
        let drifted = view.current.get(key) != Some(&st.spec);
        let pruned = view.options.prune || st.prune;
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
        self.removals.push(Removal {
            kind: view.idx,
            key: key.to_string(),
            action,
            exists,
            change: self.changes.len(),
            soft,
        });
        self.changes.push(Change {
            module: self.module.to_string(),
            kind: view.name.to_string(),
            key: key.to_string(),
            action,
            drift: drifted,
            origin: None,
            notes,
            diff: Vec::new(),
            error: None,
        });
    }

    pub(super) async fn remove(&mut self) -> anyhow::Result<()> {
        let mut removals = std::mem::take(&mut self.removals);
        removals.sort_by_key(|r| std::cmp::Reverse(r.kind));
        for removal in removals {
            self.remove_one(removal).await?;
        }
        Ok(())
    }

    async fn remove_one(&mut self, removal: Removal) -> anyhow::Result<()> {
        let Removal {
            kind: idx,
            key,
            action,
            exists,
            change: ci,
            soft,
        } = removal;
        let dry = self.dry();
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
            Ok(()) => Ok(()),
            Err(e) if dry => {
                self.changes[ci].error = Some(format!("{e:#}"));
                Ok(())
            }
            Err(e) => Err(e.context(format!("{}:{}/{key}", self.module, kind.name()))),
        }
    }
}

fn classify(cur: Option<&Value>, managed: bool, spec: &Value) -> Action {
    match (cur, managed) {
        (None, _) => Action::Create,
        (Some(_), false) => Action::Adopt,
        (Some(c), true) if c != spec => Action::Update,
        // Equal in the database. Bookkeeping may still differ (a
        // prune flag, an origin, files edited to match a manual
        // change): apply records it without calling the kind.
        (Some(_), true) => Action::Unchanged,
    }
}

/// The defaults pass only touches product defaults nobody took over: it
/// creates a missing one and follows a changed one while its row is untouched.
fn defaults_may(action: Action, st: Option<&StateRow>, r: &Resource, drift: bool) -> bool {
    let by_defaults = st.is_some_and(|s| s.origin == ORIGIN_DEFAULTS);
    r.origin == ORIGIN_DEFAULTS
        && match action {
            Action::Create => st.is_none(),
            Action::Update => by_defaults && !drift,
            Action::Unchanged => by_defaults,
            _ => false,
        }
}
