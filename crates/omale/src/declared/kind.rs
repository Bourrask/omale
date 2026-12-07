//! The module-facing trait: a typed resource [`Kind`](super::Kind) and what
//! its methods see.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;

use super::erase::{DynKind, Typed};
use super::Ref;
use crate::module::{Module, ModuleCtx, ModuleTx};

/// What [`Kind::prepare`] sees besides the spec: the resource's key and
/// origin, the module's resolved config, and file access relative to
/// the declaring file.
pub struct PrepareCx<'a, M: Module> {
    pub(super) key: &'a str,
    pub(super) origin: &'a str,
    pub(super) dir: Option<&'a Path>,
    pub(super) config: &'a M::Config,
}

impl<'a, M: Module> PrepareCx<'a, M> {
    pub fn key(&self) -> &str {
        self.key
    }

    /// The declaring file's path, or `defaults` / `code` / `inline config`.
    pub fn origin(&self) -> &str {
        self.origin
    }

    pub fn config(&self) -> &M::Config {
        self.config
    }

    /// `rel` resolved against the declaring file's directory (the working
    /// directory for resources not from a file). Absolute paths pass.
    pub fn path(&self, rel: &str) -> PathBuf {
        match self.dir {
            Some(dir) => dir.join(rel),
            None => PathBuf::from(rel),
        }
    }

    /// Read a file named relative to the declaring file — templates,
    /// bodies. The content becomes part of the prepared spec, so `plan`
    /// sees a changed file as a changed resource.
    pub fn read_to_string(&self, rel: &str) -> Result<String, String> {
        let path = self.path(rel);
        std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// What a kind's database methods see: the module's own ctx (config,
/// wiring, metrics) and the product's composition for references.
pub struct KindCx<'a, M: Module> {
    pub(super) mc: &'a ModuleCtx<M>,
    pub(super) product: &'a HashSet<String>,
}

impl<'a, M: Module> KindCx<'a, M> {
    pub fn mc(&self) -> &ModuleCtx<M> {
        self.mc
    }

    /// Whether the product composes the referenced module. A reference into
    /// an uncomposed module passed boot validation by standing down: the
    /// kind keeps it and ignores it (optional wiring).
    pub fn is_wired(&self, r: &Ref) -> bool {
        self.product.contains(&r.module)
    }
}

/// A typed resource kind of module `M`, operating on `M`'s own schema only.
///
/// `Spec` is the declared shape (TOML table → serde; use
/// `#[serde(deny_unknown_fields)]` so a typo fails the boot). The host
/// compares specs as JSON after a serde round trip: [`read`](Kind::read)
/// must map rows back to exactly what a declaration of the same resource
/// prepares to. The field name `prune` is reserved on resources.
///
/// Every method but `read` runs inside the reconciling transaction and may
/// `enqueue` the module's normal events.
#[async_trait::async_trait]
pub trait Kind<M: Module>: Send + Sync + 'static {
    type Spec: Serialize + DeserializeOwned + Send + Sync + 'static;

    /// The kind's name in config and references: lowercase, `[a-z][a-z0-9_]*`.
    fn name(&self) -> &'static str;

    /// Product defaults (from the module's builder): declared resources
    /// with origin `defaults`. A file entry with the same key replaces one;
    /// `defaults = false` on the kind table drops them all.
    fn defaults(&self) -> Vec<(String, Self::Spec)> {
        Vec::new()
    }

    /// Validate and normalize at boot (after config resolution): rules
    /// parse, files read (relative to the declaring file), templates
    /// compiled. An `Err` fails the boot, prefixed with the file and path.
    fn prepare(&self, spec: Self::Spec, _cx: &PrepareCx<'_, M>) -> Result<Self::Spec, String> {
        Ok(spec)
    }

    /// References to other declared resources; each must name a declared
    /// resource of a composed module, or a module the product does not
    /// compose (it then stands down).
    fn references(&self, _spec: &Self::Spec) -> Vec<Ref> {
        Vec::new()
    }

    /// Modules this kind's references may name although the product does
    /// not compose them (optional wiring: such a reference stands down). A
    /// reference into any other absent module fails the boot — a typo like
    /// `cmr:list/x` must not pass as "not composed".
    fn optional_targets(&self) -> &'static [&'static str] {
        &[]
    }

    /// A rule over the whole declared set of this kind (after `prepare`),
    /// e.g. "at most one default". An `Err` fails the boot.
    fn check_all(&self, _all: &[(&str, &Self::Spec)]) -> Result<(), String> {
        Ok(())
    }

    /// Every resource of this kind in the database, managed or UI-made, by
    /// key. A UI-made row without a stored key gets a derived one that
    /// `update`/`delete` also accept (it is what `export` prints).
    async fn read(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
    ) -> anyhow::Result<Vec<(String, Self::Spec)>>;

    async fn create(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
        spec: &Self::Spec,
    ) -> anyhow::Result<()>;

    /// Also used to adopt a UI-made resource — always, even when it already
    /// matches, to set module-side state tied to being declared.
    async fn update(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
        spec: &Self::Spec,
    ) -> anyhow::Result<()>;

    /// Only ever called for a pruned managed resource.
    async fn delete(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
    ) -> anyhow::Result<()>;

    /// A dry-run note shown by `plan` for a create/update/adopt ("would
    /// notify 12 members"). Runs in the plan's rolled-back transaction.
    async fn preview(
        &self,
        _cx: &KindCx<'_, M>,
        _tx: &mut ModuleTx<'_, M>,
        _key: &str,
        _spec: &Self::Spec,
    ) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
}

/// One kind as `Module::declared` returns it: `DeclaredKind::new(MyKind)`.
pub struct DeclaredKind<M: Module> {
    pub(super) inner: Box<dyn DynKind<M>>,
}

impl<M: Module> DeclaredKind<M> {
    pub fn new<K: Kind<M>>(kind: K) -> Self {
        Self {
            inner: Box::new(Typed(kind)),
        }
    }
}
