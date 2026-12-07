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
/// legitimately serves several profiles of a product; a `.config_value` naming
/// one fails, because that is a typo in code.
pub(crate) fn resolve(src: Sources<'_>, registered: &[&'static str]) -> anyhow::Result<Resolved> {
    let mut modules: Vec<&'static str> = registered.to_vec();
    modules.push(HOST_SECTION);
    let modules = modules.as_slice();
    let mut sections: HashMap<&'static str, Value> = HashMap::new();
    let mut declared: Vec<RawDeclared> = Vec::new();

    for (module, value) in src.code {
        if !modules.contains(module) {
            anyhow::bail!("config_value for unknown module '{module}'");
        }
        let mut value = value.clone();
        take_declared(&mut declared, module, &mut value, "code", None, None);
        merge_into(&mut sections, module, value);
    }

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
    for ConfigDoc {
        origin,
        dir,
        text,
        layer,
    } in docs
    {
        let table: toml::Table =
            toml::from_str(&text).map_err(|e| anyhow::anyhow!("{origin}: {e}"))?;
        for (key, value) in table {
            let Some(module) = modules.iter().find(|m| **m == key) else {
                tracing::warn!(section = %key, "config section matches no module in this profile");
                continue;
            };
            let mut json = serde_json::to_value(value)?;
            if !json.is_object() {
                anyhow::bail!("{origin}: [{key}] must be a table");
            }
            take_declared(
                &mut declared,
                module,
                &mut json,
                &origin,
                dir.clone(),
                layer,
            );
            merge_into(&mut sections, module, json);
        }
    }

    for (key, raw) in std::env::vars() {
        let Some(rest) = key.strip_prefix(ENV_PREFIX) else {
            continue;
        };
        let Some((module_seg, path)) = rest.split_once("__") else {
            tracing::warn!(var = %key, "config env var without a __KEY part; ignored");
            continue;
        };
        let Some(module) = modules.iter().find(|m| env_segment(m) == module_seg) else {
            // Env is process-global; a var may target a module of another
            // profile sharing the environment.
            tracing::warn!(var = %key, "config env var matches no module in this profile");
            continue;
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
        merge_into(&mut sections, module, nest_under(&segs, leaf));
    }

    let host = section_into(HOST_SECTION, sections.remove(HOST_SECTION))?;
    let declared = overlay_layers(declared);
    Ok(Resolved {
        sections,
        declared,
        host,
    })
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
    out: &mut Vec<RawDeclared>,
    module: &'static str,
    section: &mut Value,
    origin: &str,
    dir: Option<PathBuf>,
    layer: Option<usize>,
) {
    if module == HOST_SECTION {
        return;
    }
    if let Some(value) = section.as_object_mut().and_then(|o| o.remove(DECLARED_KEY)) {
        out.push(RawDeclared {
            module,
            origin: origin.to_string(),
            dir,
            layer,
            value,
        });
    }
}

/// Config directories are layers, like settings: a resource a later directory
/// declares again overlays the earlier one field by field. A key declared
/// twice within one layer is left as is for `declared::assemble` to fail the
/// boot naming both files.
fn overlay_layers(mut docs: Vec<RawDeclared>) -> Vec<RawDeclared> {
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
    let mut seen: HashMap<ResourceKey, Holder> = HashMap::new();
    let n = docs.len();
    for i in 0..n {
        let Some(layer) = docs[i].layer else {
            continue;
        };
        let module = docs[i].module;
        let mut amend: Vec<Amend> = Vec::new();
        if let Value::Object(kinds) = &docs[i].value {
            for (kind, entries) in kinds {
                let Value::Object(entries) = entries else {
                    continue;
                };
                for (key, spec) in entries {
                    // Scalars on a kind table are its options, not resources.
                    if !spec.is_object() {
                        continue;
                    }
                    let id = ResourceKey {
                        module,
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
        }
        for Amend { kind, key, doc: j } in amend {
            let take = |v: &mut Value| {
                v.get_mut(&kind)
                    .and_then(Value::as_object_mut)
                    .and_then(|e| e.remove(&key))
            };
            let (Some(later), Some(mut merged)) =
                (take(&mut docs[i].value), take(&mut docs[j].value))
            else {
                continue;
            };
            deep_merge(&mut merged, later);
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
    }
    docs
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
