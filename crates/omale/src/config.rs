//! Module configuration: the host resolves each module's typed section from
//! code, TOML files and env, and hands it over through `ModuleCtx::config()`;
//! modules never read files or env vars themselves.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::declared::{RawDeclared, DECLARED_KEY};

const ENV_PREFIX: &str = "OMALE_CFG_";
/// `host` is therefore a reserved module name.
pub(crate) const HOST_SECTION: &str = "host";

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct HostSettings {
    pub(crate) apply_declared: ApplyDeclared,
    /// Raised by the deployment with each config change: an old pod
    /// restarting mid-rollout cannot apply stale declared resources over newer
    /// ones.
    pub(crate) declared_generation: Option<u64>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ApplyDeclared {
    #[default]
    Off,
    Boot,
}

/// Lowest layer first.
pub(crate) struct Sources<'a> {
    pub(crate) code: &'a [(&'static str, Value)],
    pub(crate) file: Option<&'a Path>,
    pub(crate) dirs: &'a [PathBuf],
    pub(crate) inline: Option<&'a str>,
}

pub(crate) struct Resolved {
    pub(crate) sections: HashMap<&'static str, Value>,
    /// In layer order.
    pub(crate) declared: Vec<RawDeclared>,
    pub(crate) host: HostSettings,
}

/// One TOML source.
struct ConfigDoc {
    origin: String,
    /// File-relative paths in declared resources resolve against it.
    dir: Option<PathBuf>,
    text: String,
    /// Index of the config directory it came from.
    layer: Option<usize>,
}

impl ConfigDoc {
    fn read(path: &Path, layer: Option<usize>) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("config file {}: {e}", path.display()))?;
        Ok(Self {
            origin: path.display().to_string(),
            dir: path.parent().map(Path::to_path_buf),
            text,
            layer,
        })
    }
}

/// A file section naming no registered module only warns, because one file
/// legitimately serves several binaries of a product; a `.config_value` naming
/// one fails, because that is a typo in code.
pub(crate) fn resolve(src: Sources<'_>, registered: &[&'static str]) -> anyhow::Result<Resolved> {
    let mut modules: Vec<&'static str> = registered.to_vec();
    modules.push(HOST_SECTION);
    let mut acc = Accumulator {
        modules: &modules,
        sections: HashMap::new(),
        declared: Vec::new(),
    };
    acc.apply_code(src.code)?;
    for doc in collect_docs(&src)? {
        acc.apply_doc(doc)?;
    }
    acc.apply_env()?;

    let Accumulator {
        mut sections,
        declared,
        ..
    } = acc;
    let host = section_into(HOST_SECTION, sections.remove(HOST_SECTION))?;
    let declared = overlay_layers(declared);
    Ok(Resolved {
        sections,
        declared,
        host,
    })
}

/// The file, then each directory's `*.toml` in name order, then inline text:
/// later documents override earlier ones.
fn collect_docs(src: &Sources<'_>) -> anyhow::Result<Vec<ConfigDoc>> {
    let mut docs: Vec<ConfigDoc> = Vec::new();
    if let Some(path) = src.file {
        docs.push(ConfigDoc::read(path, None)?);
    }
    for (layer, dir) in src.dirs.iter().enumerate() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .map_err(|e| anyhow::anyhow!("config directory {}: {e}", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "toml"))
            .collect();
        files.sort();
        for path in files {
            docs.push(ConfigDoc::read(&path, Some(layer))?);
        }
    }
    if let Some(text) = src.inline {
        docs.push(ConfigDoc {
            origin: "inline config".to_string(),
            dir: None,
            text: text.to_string(),
            layer: None,
        });
    }
    Ok(docs)
}

/// Sections and declared resources gathered layer by layer.
struct Accumulator<'m> {
    modules: &'m [&'static str],
    sections: HashMap<&'static str, Value>,
    declared: Vec<RawDeclared>,
}

impl Accumulator<'_> {
    fn apply_code(&mut self, code: &[(&'static str, Value)]) -> anyhow::Result<()> {
        for (module, value) in code {
            if !self.modules.contains(module) {
                anyhow::bail!("config_value for unknown module '{module}'");
            }
            let mut value = value.clone();
            self.declared
                .extend(take_declared(module, &mut value, "code", None, None));
            merge_into(&mut self.sections, module, value);
        }
        Ok(())
    }

    fn apply_doc(&mut self, doc: ConfigDoc) -> anyhow::Result<()> {
        let ConfigDoc {
            origin,
            dir,
            text,
            layer,
        } = doc;
        let table: toml::Table =
            toml::from_str(&text).map_err(|e| anyhow::anyhow!("{origin}: {e}"))?;
        for (key, value) in table {
            let Some(module) = self.modules.iter().find(|m| **m == key) else {
                tracing::warn!(section = %key, "config section matches no module composed in this host");
                return Ok(());
            };
            let mut json = serde_json::to_value(value)?;
            if !json.is_object() {
                anyhow::bail!("{origin}: [{key}] must be a table");
            }
            self.declared.extend(take_declared(
                module,
                &mut json,
                &origin,
                dir.clone(),
                layer,
            ));
            merge_into(&mut self.sections, module, json);
        }
        Ok(())
    }

    fn apply_env(&mut self) -> anyhow::Result<()> {
        for (key, raw) in std::env::vars() {
            if let Some(rest) = key.strip_prefix(ENV_PREFIX) {
                self.apply_env_var(&key, rest, raw)?;
            }
        }
        Ok(())
    }

    /// `rest` is `key` without the prefix: `<MODULE>__<KEY>[__<KEY>...]`.
    fn apply_env_var(&mut self, key: &str, rest: &str, raw: String) -> anyhow::Result<()> {
        let Some((module_seg, path)) = rest.split_once("__") else {
            tracing::warn!(var = %key, "config env var without a __KEY part; ignored");
            return Ok(());
        };
        let Some(module) = self.modules.iter().find(|m| env_segment(m) == module_seg) else {
            // Env is process-global; a var may target a module of another
            // binary sharing the environment.
            tracing::warn!(var = %key, "config env var matches no module composed in this host");
            return Ok(());
        };
        let segs: Vec<&str> = path.split("__").collect();
        anyhow::ensure!(
            !segs[0].eq_ignore_ascii_case(DECLARED_KEY),
            "{key}: declared resources come from config files, not env — declare them under \
             [{module}.{DECLARED_KEY}] in a config file"
        );
        let leaf = raw
            .parse::<Value>()
            .ok()
            .filter(|v| !v.is_object() && !v.is_array())
            .unwrap_or(Value::String(raw));
        merge_into(&mut self.sections, module, nest_under(&segs, leaf));
        Ok(())
    }
}

/// `["a", "b"]`, `v` → `{"a": {"b": v}}`, keys lowercased.
fn nest_under(path: &[&str], leaf: Value) -> Value {
    path.iter().rev().fold(
        leaf,
        |value, seg| serde_json::json!({ seg.to_lowercase(): value }),
    )
}

/// Resources are kept per source, never deep-merged: a key declared twice
/// is caught naming both files.
fn take_declared(
    module: &'static str,
    section: &mut Value,
    origin: &str,
    dir: Option<PathBuf>,
    layer: Option<usize>,
) -> Option<RawDeclared> {
    if module == HOST_SECTION {
        return None;
    }
    let value = section.as_object_mut()?.remove(DECLARED_KEY)?;
    Some(RawDeclared {
        module,
        origin: origin.to_string(),
        dir,
        layer,
        value,
    })
}

#[derive(PartialEq, Eq, Hash)]
struct ResourceKey {
    module: &'static str,
    kind: String,
    key: String,
}

/// The doc holding a resource and the last layer declaring it.
#[derive(Clone, Copy)]
struct Holder {
    doc: usize,
    layer: usize,
}

/// A resource of the current doc to merge into the earlier `doc`.
struct Amend {
    kind: String,
    key: String,
    doc: usize,
}

/// Config directories are layers, like settings: a resource a later directory
/// declares again overlays the earlier one field by field. A key declared
/// twice within one layer is left as is for `declared::assemble` to fail the
/// boot naming both files.
fn overlay_layers(mut docs: Vec<RawDeclared>) -> Vec<RawDeclared> {
    let mut seen: HashMap<ResourceKey, Holder> = HashMap::new();
    for i in 0..docs.len() {
        let Some(layer) = docs[i].layer else {
            continue;
        };
        for amend in amendments(&docs[i], i, layer, &mut seen) {
            overlay(&mut docs, i, amend, &mut seen);
        }
    }
    docs
}

/// Records the resources `doc` declares first and returns those an earlier
/// layer already declared.
fn amendments(
    doc: &RawDeclared,
    i: usize,
    layer: usize,
    seen: &mut HashMap<ResourceKey, Holder>,
) -> Vec<Amend> {
    let mut amend: Vec<Amend> = Vec::new();
    let Value::Object(kinds) = &doc.value else {
        return amend;
    };
    for (kind, entries) in kinds {
        let Value::Object(entries) = entries else {
            continue;
        };
        // Scalars on a kind table are its options, not resources.
        for (key, _) in entries.iter().filter(|(_, spec)| spec.is_object()) {
            let id = ResourceKey {
                module: doc.module,
                kind: kind.clone(),
                key: key.clone(),
            };
            match seen.get(&id) {
                Some(held) if held.layer < layer => amend.push(Amend {
                    kind: kind.clone(),
                    key: key.clone(),
                    doc: held.doc,
                }),
                Some(_) => {}
                None => {
                    seen.insert(id, Holder { doc: i, layer });
                }
            }
        }
    }
    amend
}

/// Moves the resource out of both docs into a new merged doc appended at the
/// end, which later layers then overlay in turn.
fn overlay(
    docs: &mut Vec<RawDeclared>,
    i: usize,
    Amend { kind, key, doc: j }: Amend,
    seen: &mut HashMap<ResourceKey, Holder>,
) {
    let take = |v: &mut Value| {
        v.get_mut(&kind)
            .and_then(Value::as_object_mut)
            .and_then(|e| e.remove(&key))
    };
    let (Some(later), Some(mut merged)) = (take(&mut docs[i].value), take(&mut docs[j].value))
    else {
        return;
    };
    deep_merge(&mut merged, later);
    let module = docs[i].module;
    let layer = docs[i].layer.unwrap_or_default();
    let origin = format!("{}, overlaid by {}", docs[j].origin, docs[i].origin);
    let mut value = serde_json::Map::new();
    value.insert(kind.clone(), serde_json::json!({ key.clone(): merged }));
    seen.insert(
        ResourceKey { module, kind, key },
        Holder {
            doc: docs.len(),
            layer,
        },
    );
    docs.push(RawDeclared {
        module,
        origin,
        dir: docs[j].dir.clone(),
        layer: Some(layer),
        value: Value::Object(value),
    });
}

fn env_segment(module: &str) -> String {
    module.to_uppercase().replace('-', "_")
}

fn merge_into(sections: &mut HashMap<&'static str, Value>, module: &'static str, over: Value) {
    match sections.entry(module) {
        std::collections::hash_map::Entry::Occupied(mut e) => deep_merge(e.get_mut(), over),
        std::collections::hash_map::Entry::Vacant(e) => {
            e.insert(over);
        }
    }
}

fn deep_merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (k, v) in over {
                match base.get_mut(&k) {
                    Some(slot) => deep_merge(slot, v),
                    None => {
                        base.insert(k, v);
                    }
                }
            }
        }
        (base, over) => *base = over,
    }
}

/// An empty section counts as absent: `type Config = ();` tolerates a
/// scaffolded empty `[section]` while real keys for a config-less module still
/// fail boot.
pub(crate) fn section_into<C: serde::de::DeserializeOwned + Default>(
    module: &str,
    section: Option<Value>,
) -> anyhow::Result<C> {
    match section {
        None => Ok(C::default()),
        Some(Value::Object(map)) if map.is_empty() => Ok(C::default()),
        Some(v) => serde_json::from_value(v)
            .map_err(|e| anyhow::anyhow!("config for module '{module}': {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn resolve_simple(
        code: &[(&'static str, Value)],
        inline: Option<&str>,
        modules: &[&'static str],
    ) -> anyhow::Result<Resolved> {
        resolve(
            Sources {
                code,
                file: None,
                dirs: &[],
                inline,
            },
            modules,
        )
    }

    #[test]
    fn layers_merge_in_priority_order() {
        let r = resolve_simple(
            &[("todos", json!({"open_limit": 3, "nested": {"a": 1}}))],
            Some("[todos]\nopen_limit = 10\n[todos.nested]\nb = 2\n"),
            &["todos"],
        )
        .unwrap();
        assert_eq!(
            r.sections["todos"],
            json!({"open_limit": 10, "nested": {"a": 1, "b": 2}})
        );
    }

    #[test]
    fn unknown_code_value_module_fails() {
        assert!(resolve_simple(&[("nope", json!({}))], None, &["todos"]).is_err());
    }

    #[test]
    fn unknown_file_section_only_warns() {
        let r = resolve_simple(&[], Some("[other]\nx = 1\n"), &["todos"]).unwrap();
        assert!(r.sections.is_empty());
    }

    #[test]
    fn declared_tables_leave_the_section_per_source() {
        let r = resolve_simple(
            &[("todos", json!({"declared": {"tag": {"a": {"label": "A"}}}}))],
            Some("[todos]\nx = 1\n[todos.declared.tag.b]\nlabel = \"B\"\n[host]\napply_declared = \"boot\"\ndeclared_generation = 7\n"),
            &["todos"],
        )
        .unwrap();
        assert_eq!(r.sections["todos"], json!({"x": 1}));
        let origins: Vec<&str> = r.declared.iter().map(|d| d.origin.as_str()).collect();
        assert_eq!(origins, vec!["code", "inline config"]);
        assert_eq!(r.host.apply_declared, ApplyDeclared::Boot);
        assert_eq!(r.host.declared_generation, Some(7));
        assert!(!r.sections.contains_key("host"));
    }

    #[test]
    fn empty_section_counts_as_absent() {
        let got: () = section_into("web", Some(json!({}))).unwrap();
        got
    }

    #[test]
    fn keys_for_configless_module_fail() {
        assert!(section_into::<()>("web", Some(json!({"x": 1}))).is_err());
    }
}
