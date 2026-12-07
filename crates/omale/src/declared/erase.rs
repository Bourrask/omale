//! Kind erasure (host-internal): `Module::declared` becomes an
//! `ErasedKinds` the host can hold without knowing the module type.

use std::collections::HashSet;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::Value;

use super::desired::Resource;
use super::reconcile::{Run, RunInput};
use super::refs::valid_kind_name;
use super::{managed_keys, DeclaredKind, Kind, KindCx, PrepareCx, Ref};
use crate::module::{Module, ModuleCtx, ModuleRuntime, ModuleTx};

#[async_trait::async_trait]
pub(super) trait DynKind<M: Module>: Send + Sync {
    fn name(&self) -> &'static str;
    fn defaults(&self) -> Result<Vec<(String, Value)>, String>;
    /// Deserialize + re-serialize (normalization) and the references.
    fn parse(&self, v: Value) -> Result<(Value, Vec<Ref>), String>;
    fn prepare(&self, v: Value, cx: &PrepareCx<'_, M>) -> Result<Value, String>;
    fn optional_targets(&self) -> &'static [&'static str];
    fn check_all(&self, all: &[(&str, &Value)]) -> Result<(), String>;
    async fn read(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
    ) -> anyhow::Result<Vec<(String, Value)>>;
    async fn create(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
        v: &Value,
    ) -> anyhow::Result<()>;
    async fn update(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
        v: &Value,
    ) -> anyhow::Result<()>;
    async fn delete(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
    ) -> anyhow::Result<()>;
    async fn preview(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
        v: &Value,
    ) -> anyhow::Result<Option<String>>;
}

pub(super) struct Typed<K>(pub(super) K);

fn spec_of<S: DeserializeOwned>(v: &Value) -> anyhow::Result<S> {
    serde_json::from_value(v.clone()).map_err(|e| anyhow::anyhow!("stored spec: {e}"))
}

#[async_trait::async_trait]
impl<M: Module, K: Kind<M>> DynKind<M> for Typed<K> {
    fn name(&self) -> &'static str {
        self.0.name()
    }

    fn defaults(&self) -> Result<Vec<(String, Value)>, String> {
        self.0
            .defaults()
            .into_iter()
            .map(|(k, s)| Ok((k, serde_json::to_value(&s).map_err(|e| e.to_string())?)))
            .collect()
    }

    fn parse(&self, v: Value) -> Result<(Value, Vec<Ref>), String> {
        let spec: K::Spec = serde_json::from_value(v).map_err(|e| e.to_string())?;
        let refs = self.0.references(&spec);
        let v = serde_json::to_value(&spec).map_err(|e| e.to_string())?;
        Ok((v, refs))
    }

    fn prepare(&self, v: Value, cx: &PrepareCx<'_, M>) -> Result<Value, String> {
        let spec: K::Spec = serde_json::from_value(v).map_err(|e| e.to_string())?;
        let spec = self.0.prepare(spec, cx)?;
        serde_json::to_value(&spec).map_err(|e| e.to_string())
    }

    fn optional_targets(&self) -> &'static [&'static str] {
        self.0.optional_targets()
    }

    fn check_all(&self, all: &[(&str, &Value)]) -> Result<(), String> {
        let specs: Vec<(&str, K::Spec)> = all
            .iter()
            .map(|(k, v)| {
                Ok((
                    *k,
                    serde_json::from_value((*v).clone()).map_err(|e| e.to_string())?,
                ))
            })
            .collect::<Result<_, String>>()?;
        let refs: Vec<(&str, &K::Spec)> = specs.iter().map(|(k, s)| (*k, s)).collect();
        self.0.check_all(&refs)
    }

    async fn read(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
    ) -> anyhow::Result<Vec<(String, Value)>> {
        self.0
            .read(cx, tx)
            .await?
            .into_iter()
            .map(|(k, s)| Ok((k, serde_json::to_value(&s)?)))
            .collect()
    }

    async fn create(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
        v: &Value,
    ) -> anyhow::Result<()> {
        self.0.create(cx, tx, key, &spec_of(v)?).await
    }

    async fn update(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
        v: &Value,
    ) -> anyhow::Result<()> {
        self.0.update(cx, tx, key, &spec_of(v)?).await
    }

    async fn delete(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
    ) -> anyhow::Result<()> {
        self.0.delete(cx, tx, key).await
    }

    async fn preview(
        &self,
        cx: &KindCx<'_, M>,
        tx: &mut ModuleTx<'_, M>,
        key: &str,
        v: &Value,
    ) -> anyhow::Result<Option<String>> {
        self.0.preview(cx, tx, key, &spec_of(v)?).await
    }
}

/// One resource of a kind, as the host passes it around: a product default,
/// or a row `op config export` prints.
pub(crate) struct SpecRow {
    pub(crate) kind: &'static str,
    pub(crate) key: String,
    pub(crate) spec: Value,
}

type BoxFut<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// A module's kinds with `M` erased (built at `.module(m)` time).
pub(crate) trait ErasedKinds: Send + Sync {
    fn names(&self) -> Vec<&'static str>;
    fn defaults(&self) -> Result<Vec<SpecRow>, String>;
    /// `None`: no such kind.
    fn parse(&self, kind: &str, v: Value) -> Option<Result<(Value, Vec<Ref>), String>>;
    fn optional_targets(&self, kind: &str) -> &'static [&'static str];
    fn prepare(&self, rt: &Arc<ModuleRuntime>, r: &Resource) -> Result<Value, String>;
    /// `Kind::check_all` over each kind's prepared resources: (kind, error).
    fn check_all(&self, resources: &[Resource]) -> Result<(), (String, String)>;
    fn run<'a>(
        &'a self,
        rt: Arc<ModuleRuntime>,
        input: RunInput<'a>,
    ) -> BoxFut<'a, anyhow::Result<Run>>;
    fn export<'a>(
        &'a self,
        rt: Arc<ModuleRuntime>,
        kind: Option<&'a str>,
        include_managed: bool,
        product: &'a HashSet<String>,
    ) -> BoxFut<'a, anyhow::Result<Vec<SpecRow>>>;
}

pub(super) struct TypedKinds<M: Module> {
    pub(super) kinds: Vec<Box<dyn DynKind<M>>>,
}

/// `Module::declared` → the host's erased form; `None` for a module without
/// kinds. Kind names must be well-formed and unique.
pub(crate) fn erase<M: Module>(
    module: &'static str,
    kinds: Vec<DeclaredKind<M>>,
) -> anyhow::Result<Option<Arc<dyn ErasedKinds>>> {
    if kinds.is_empty() {
        return Ok(None);
    }
    let mut seen = HashSet::new();
    for k in &kinds {
        let name = k.inner.name();
        anyhow::ensure!(
            valid_kind_name(name),
            "module '{module}' declares a resource kind named '{name}': use [a-z][a-z0-9_]*"
        );
        anyhow::ensure!(
            name != "prune" && name != "defaults",
            "module '{module}': '{name}' is a reserved kind option, not a kind name"
        );
        anyhow::ensure!(
            seen.insert(name),
            "module '{module}' declares resource kind '{name}' twice"
        );
    }
    Ok(Some(Arc::new(TypedKinds {
        kinds: kinds.into_iter().map(|k| k.inner).collect(),
    })))
}

impl<M: Module> TypedKinds<M> {
    pub(super) fn kind(&self, name: &str) -> Option<&dyn DynKind<M>> {
        self.kinds
            .iter()
            .find(|k| k.name() == name)
            .map(|k| k.as_ref())
    }
}

impl<M: Module> ErasedKinds for TypedKinds<M> {
    fn names(&self) -> Vec<&'static str> {
        self.kinds.iter().map(|k| k.name()).collect()
    }

    fn defaults(&self) -> Result<Vec<SpecRow>, String> {
        let mut out = Vec::new();
        for k in &self.kinds {
            for (key, spec) in k.defaults()? {
                out.push(SpecRow {
                    kind: k.name(),
                    key,
                    spec,
                });
            }
        }
        Ok(out)
    }

    fn parse(&self, kind: &str, v: Value) -> Option<Result<(Value, Vec<Ref>), String>> {
        self.kind(kind).map(|k| k.parse(v))
    }

    fn optional_targets(&self, kind: &str) -> &'static [&'static str] {
        self.kind(kind).map(|k| k.optional_targets()).unwrap_or(&[])
    }

    fn prepare(&self, rt: &Arc<ModuleRuntime>, r: &Resource) -> Result<Value, String> {
        let mc = ModuleCtx::<M>::__from_runtime(rt.clone());
        let cx = PrepareCx::<M> {
            key: &r.key,
            origin: &r.origin,
            dir: r.dir.as_deref(),
            config: mc.config(),
        };
        let kind = self
            .kind(&r.kind)
            .expect("resources are parsed against their kind");
        kind.prepare(r.spec.clone(), &cx)
    }

    fn check_all(&self, resources: &[Resource]) -> Result<(), (String, String)> {
        for k in &self.kinds {
            let all: Vec<(&str, &Value)> = resources
                .iter()
                .filter(|r| r.kind == k.name())
                .map(|r| (r.key.as_str(), &r.spec))
                .collect();
            k.check_all(&all).map_err(|e| (k.name().to_string(), e))?;
        }
        Ok(())
    }

    fn run<'a>(
        &'a self,
        rt: Arc<ModuleRuntime>,
        input: RunInput<'a>,
    ) -> BoxFut<'a, anyhow::Result<Run>> {
        Box::pin(self.run_typed(rt, input))
    }

    fn export<'a>(
        &'a self,
        rt: Arc<ModuleRuntime>,
        kind: Option<&'a str>,
        include_managed: bool,
        product: &'a HashSet<String>,
    ) -> BoxFut<'a, anyhow::Result<Vec<SpecRow>>> {
        Box::pin(self.export_typed(rt, kind, include_managed, product))
    }
}

impl<M: Module> TypedKinds<M> {
    async fn export_typed(
        &self,
        rt: Arc<ModuleRuntime>,
        kind: Option<&str>,
        include_managed: bool,
        product: &HashSet<String>,
    ) -> anyhow::Result<Vec<SpecRow>> {
        let mc = ModuleCtx::<M>::__from_runtime(rt);
        let cx = KindCx { mc: &mc, product };
        let mut tx = mc.tx().await?;
        let mut out = Vec::new();
        for k in self
            .kinds
            .iter()
            .filter(|k| kind.is_none_or(|want| want == k.name()))
        {
            let managed = managed_keys(&mut tx, k.name()).await?;
            let rows = k.read(&cx, &mut tx).await?.into_iter();
            out.extend(
                rows.filter(|(key, _)| include_managed || !managed.contains(key))
                    .map(|(key, spec)| SpecRow {
                        kind: k.name(),
                        key,
                        spec,
                    }),
            );
        }
        tx.rollback().await?;
        Ok(out)
    }
}
