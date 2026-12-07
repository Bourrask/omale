//! The desired state: config sources and kind defaults assembled into
//! validated resources per module (host-internal, before any database work).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use super::erase::SpecRow;
use super::{check_key, ErasedKinds, Ref, DECLARED_KEY, ORIGIN_DEFAULTS};

/// A declared or managed resource, as the host holds it.
#[derive(Clone, Debug)]
pub(crate) struct Resource {
    pub(crate) kind: String,
    pub(crate) key: String,
    pub(crate) spec: Value,
    pub(crate) origin: String,
    pub(crate) dir: Option<PathBuf>,
    pub(crate) prune: bool,
    pub(crate) refs: Vec<Ref>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct KindOptions {
    pub(crate) prune: bool,
    pub(crate) defaults: bool,
}

impl Default for KindOptions {
    fn default() -> Self {
        Self {
            prune: false,
            defaults: true,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ModuleDesired {
    pub(crate) resources: Vec<Resource>,
    pub(crate) options: HashMap<String, KindOptions>,
    /// Some config source declares something for this module (a resource
    /// or a kind option). False while the module holds resources managed
    /// from files means the config went missing: boot applies stand down.
    pub(crate) sourced: bool,
}

/// One module's `declared` table from one config source.
#[derive(Clone, Debug)]
pub(crate) struct RawDeclared {
    pub(crate) module: &'static str,
    pub(crate) origin: String,
    pub(crate) dir: Option<PathBuf>,
    /// The config directory it came from (its index in read order); `None`
    /// for the config file, inline TOML and code.
    pub(crate) layer: Option<usize>,
    pub(crate) value: Value,
}
/// One registered module's resource kinds (`None`: it declares none).
pub(crate) struct ModuleKinds {
    pub(crate) module: &'static str,
    pub(crate) kinds: Option<Arc<dyn ErasedKinds>>,
}

/// The registered product's kinds, by module.
#[derive(Clone, Copy)]
struct Product<'a>(&'a [ModuleKinds]);

impl Product<'_> {
    fn kinds_of(&self, module: &str) -> Option<Arc<dyn ErasedKinds>> {
        self.0
            .iter()
            .find(|m| m.module == module)
            .and_then(|m| m.kinds.clone())
    }

    fn composes(&self, module: &str) -> bool {
        self.0.iter().any(|m| m.module == module)
    }

    fn modules(&self) -> String {
        self.0
            .iter()
            .map(|m| m.module)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Where a resource is declared: `module.declared.kind.key`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ResourceKey {
    module: String,
    kind: String,
    key: String,
}

impl ResourceKey {
    fn new(module: &str, kind: &str, key: &str) -> Self {
        Self {
            module: module.to_string(),
            kind: kind.to_string(),
            key: key.to_string(),
        }
    }
}

type Desired = BTreeMap<&'static str, ModuleDesired>;
/// Each declared resource's position in its module's `resources`.
type Index = HashMap<ResourceKey, usize>;

/// Pre-bind validation over the whole registered product: kinds, keys,
/// options, specs (serde), duplicates, defaults, references. `prepare`
/// runs later, per enabled module, once its config is resolved.
pub(crate) fn assemble(raw: Vec<RawDeclared>, kinds: &[ModuleKinds]) -> anyhow::Result<Desired> {
    let product = Product(kinds);
    let mut out = Desired::new();
    let mut index = Index::new();
    add_defaults(&mut out, &mut index, product)?;
    for doc in raw {
        add_source(&mut out, &mut index, product, doc)?;
    }
    drop_disabled_defaults(&mut out);
    check_references(&out, product)?;
    sort_in_apply_order(&mut out, product);
    Ok(out)
}

fn add_defaults(out: &mut Desired, index: &mut Index, product: Product<'_>) -> anyhow::Result<()> {
    for m in product.0 {
        let (module, Some(k)) = (m.module, &m.kinds) else {
            continue;
        };
        let defaults = k
            .defaults()
            .map_err(|e| anyhow::anyhow!("module '{module}': a default resource: {e}"))?;
        let desired = out.entry(module).or_default();
        for SpecRow { kind, key, spec } in defaults {
            let path = format!("{module}.{DECLARED_KEY}.{kind}.{key}");
            check_key(&key).map_err(|e| anyhow::anyhow!("{ORIGIN_DEFAULTS}: {path}: {e}"))?;
            let (spec, refs) = k
                .parse(kind, spec)
                .expect("defaults come from the kind itself")
                .map_err(|e| anyhow::anyhow!("{ORIGIN_DEFAULTS}: {path}: {e}"))?;
            anyhow::ensure!(
                index
                    .insert(
                        ResourceKey::new(module, kind, &key),
                        desired.resources.len()
                    )
                    .is_none(),
                "{ORIGIN_DEFAULTS}: {path}: declared twice"
            );
            desired.resources.push(Resource {
                kind: kind.to_string(),
                key,
                spec,
                origin: ORIGIN_DEFAULTS.to_string(),
                dir: None,
                prune: false,
                refs,
            });
        }
    }
    Ok(())
}

/// One config source's `[module.declared]` table: kind options and
/// resources. A resource replaces a product default of the same key; a key
/// declared by two sources fails.
fn add_source(
    out: &mut Desired,
    index: &mut Index,
    product: Product<'_>,
    doc: RawDeclared,
) -> anyhow::Result<()> {
    let module = doc.module;
    let origin = doc.origin.as_str();
    let Value::Object(by_kind) = doc.value else {
        anyhow::bail!("{origin}: [{module}.{DECLARED_KEY}] must be a table of kinds");
    };
    let Some(k) = product.kinds_of(module) else {
        anyhow::bail!(
            "{origin}: [{module}.{DECLARED_KEY}]: module '{module}' declares no resource kinds"
        );
    };
    out.entry(module).or_default().sourced = true;
    for (kind, entries) in by_kind {
        let kind_path = format!("{module}.{DECLARED_KEY}.{kind}");
        let Value::Object(entries) = entries else {
            anyhow::bail!("{origin}: [{kind_path}] must be a table");
        };
        if !k.names().contains(&kind.as_str()) {
            anyhow::bail!(
                "{origin}: [{kind_path}]: unknown kind '{kind}' (module '{module}' \
                 declares: {})",
                k.names().join(", ")
            );
        }
        let desired = out.entry(module).or_default();
        for (key, entry) in entries {
            let path = format!("{kind_path}.{key}");
            let mut spec = match entry {
                Value::Object(spec) => spec,
                scalar => {
                    let opts = desired.options.entry(kind.clone()).or_default();
                    set_kind_option(opts, &format!("{origin}: {path}"), &key, &scalar)?;
                    continue;
                }
            };
            check_key(&key).map_err(|e| anyhow::anyhow!("{origin}: {path}: {e}"))?;
            let prune = take_prune(&mut spec, &format!("{origin}: {path}"))?;
            let (spec, refs) = k
                .parse(&kind, Value::Object(spec))
                .expect("kind checked above")
                .map_err(|e| anyhow::anyhow!("{origin}: {path}: {e}"))?;
            let resource = Resource {
                kind: kind.clone(),
                key: key.clone(),
                spec,
                origin: origin.to_string(),
                dir: doc.dir.clone(),
                prune,
                refs,
            };
            match index.get(&ResourceKey::new(module, &kind, &key)) {
                Some(&i) if desired.resources[i].origin == ORIGIN_DEFAULTS => {
                    desired.resources[i] = resource;
                }
                Some(&i) => anyhow::bail!(
                    "{path} is declared twice: in {} and in {origin}",
                    desired.resources[i].origin
                ),
                None => {
                    index.insert(
                        ResourceKey::new(module, &kind, &key),
                        desired.resources.len(),
                    );
                    desired.resources.push(resource);
                }
            }
        }
    }
    Ok(())
}

/// A scalar on a kind table: one of the kind's options.
fn set_kind_option(
    opts: &mut KindOptions,
    at: &str,
    key: &str,
    value: &Value,
) -> anyhow::Result<()> {
    let flag = value
        .as_bool()
        .ok_or_else(|| anyhow::anyhow!("{at}: must be true or false"))?;
    match key {
        "prune" => opts.prune = flag,
        "defaults" => opts.defaults = flag,
        _ => anyhow::bail!(
            "{at}: unknown kind option '{key}' (options: prune, defaults; resources are tables)"
        ),
    }
    Ok(())
}

/// `prune` is bookkeeping, not part of the spec the kind sees.
fn take_prune(spec: &mut serde_json::Map<String, Value>, at: &str) -> anyhow::Result<bool> {
    match spec.remove("prune") {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(b),
        Some(_) => anyhow::bail!("{at}.prune: must be true or false"),
    }
}

/// `defaults = false` drops the kind's product defaults.
fn drop_disabled_defaults(out: &mut Desired) {
    for desired in out.values_mut() {
        let options = desired.options.clone();
        desired.resources.retain(|r| {
            r.origin != ORIGIN_DEFAULTS || options.get(&r.kind).is_none_or(|o| o.defaults)
        });
    }
}

/// References: a composed module's declared resource, or stand down.
fn check_references(out: &Desired, product: Product<'_>) -> anyhow::Result<()> {
    let declared: HashSet<ResourceKey> = out
        .iter()
        .flat_map(|(m, d)| {
            d.resources
                .iter()
                .map(move |r| ResourceKey::new(m, &r.kind, &r.key))
        })
        .collect();
    for (module, desired) in out {
        for r in &desired.resources {
            let path = format!("{module}.{DECLARED_KEY}.{}.{}", r.kind, r.key);
            for rf in &r.refs {
                if !product.composes(&rf.module) {
                    let optional = product
                        .kinds_of(module)
                        .map(|k| k.optional_targets(&r.kind))
                        .unwrap_or(&[]);
                    anyhow::ensure!(
                        optional.contains(&rf.module.as_str()),
                        "{}: {path}: reference '{rf}': no module '{}' in this product ({})",
                        r.origin,
                        rf.module,
                        if optional.is_empty() {
                            format!("modules: {}", product.modules())
                        } else {
                            format!(
                                "a {} may also name, when absent: {}",
                                r.kind,
                                optional.join(", ")
                            )
                        }
                    );
                    continue;
                }
                let target = product.kinds_of(&rf.module);
                let has_kind = target
                    .as_ref()
                    .is_some_and(|t| t.names().contains(&rf.kind.as_str()));
                anyhow::ensure!(
                    has_kind,
                    "{}: {path}: reference '{rf}': module '{}' declares no resource kind '{}'",
                    r.origin,
                    rf.module,
                    rf.kind
                );
                anyhow::ensure!(
                    declared.contains(&ResourceKey::new(&rf.module, &rf.kind, &rf.key)),
                    "{}: {path}: dangling reference '{rf}': no [{}.{DECLARED_KEY}.{}.{}] is \
                     declared",
                    r.origin,
                    rf.module,
                    rf.kind,
                    rf.key
                );
            }
        }
    }
    Ok(())
}

/// Kind declaration order, then key: the order apply walks.
fn sort_in_apply_order(out: &mut Desired, product: Product<'_>) {
    for (module, desired) in out.iter_mut() {
        let order = product
            .kinds_of(module)
            .map(|k| k.names())
            .unwrap_or_default();
        desired.resources.sort_by(|a, b| {
            let pos = |k: &str| order.iter().position(|n| *n == k);
            (pos(&a.kind), &a.key).cmp(&(pos(&b.kind), &b.key))
        });
    }
}
