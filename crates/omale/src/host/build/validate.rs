//! Checks over the whole registered product, before any module is
//! provisioned: module names, declared resources, record trust, optional
//! wiring and the contract graph.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::settings::Selection;
use crate::entitlement::Grant;
use crate::events::wiring::{TrustTable, Wiring, WiringInput};
use crate::events::{Event, Necessity, Trust};
use crate::host::register::{ConsumerMeta, PendingModule};
use crate::host::{ContractSummary, Gated, Host};
use crate::tenancy::MembershipChanged;

/// "host" and "config" are the built-in op namespaces ("host" also the host's
/// config section) and "omale-host" the framework's own consumer identity.
pub(super) fn module_names(modules: &[PendingModule]) -> anyhow::Result<()> {
    let mut seen = HashSet::new();
    for m in modules {
        if m.name == "host" || m.name == "omale-host" || m.name == "config" {
            anyhow::bail!("module name '{}' is reserved", m.name);
        }
        if !seen.insert(m.name) {
            anyhow::bail!("duplicate module name '{}'", m.name);
        }
    }
    Ok(())
}

/// A typo in `.authorities`, `.essential` or `.directory` would otherwise
/// silently reject every grant or leave a module gated. Checked against the
/// registered product, not the instance's selection: a deselected module
/// still runs elsewhere.
pub(super) fn named_modules(host: &Host<Gated>) -> anyhow::Result<()> {
    let composed: Vec<&str> = host.modules.iter().map(|m| m.name).collect();
    let named = host
        .authorities
        .iter()
        .map(|id| (".authorities", *id))
        .chain(host.essential.iter().map(|id| (".essential", *id)))
        .chain(host.directory.map(|id| (".directory", id)));
    for (setting, id) in named {
        anyhow::ensure!(
            composed.contains(&id),
            "{setting}(...) names module '{id}', which the product does not compose \
             (composed: {})",
            composed.join(", ")
        );
    }
    Ok(())
}

/// A reference to a module the product does not compose stands down rather
/// than failing. Kinds' `prepare` runs later, once config is bound.
pub(super) fn declared(
    modules: &[PendingModule],
    raw: Vec<crate::declared::RawDeclared>,
) -> anyhow::Result<BTreeMap<&'static str, crate::declared::ModuleDesired>> {
    let module_kinds: Vec<crate::declared::ModuleKinds> = modules
        .iter()
        .map(|m| {
            m.declared
                .clone()
                .map(|kinds| crate::declared::ModuleKinds {
                    module: m.name,
                    kinds,
                })
                .map_err(anyhow::Error::msg)
        })
        .collect::<anyhow::Result<_>>()?;
    crate::declared::assemble(raw, &module_kinds)
}

/// Built over the whole product, deselected modules included. Two types of one
/// event name declaring different trust fail the boot: no module can name a
/// trusted event through a type that trusts anyone.
pub(super) fn trust_table(modules: &[PendingModule]) -> anyhow::Result<TrustTable> {
    TrustTable::build(
        [
            ("omale-host", Grant::NAME, Grant::TRUST),
            (
                "omale-host",
                MembershipChanged::NAME,
                MembershipChanged::TRUST,
            ),
        ]
        .into_iter()
        .chain(
            modules
                .iter()
                .flat_map(|m| m.trust.iter().map(move |(name, t)| (m.name, *name, *t))),
        ),
    )
}

/// Which events can reach this instance. Computed before any module binds:
/// `mc.wired::<E>()` is answerable from `routes()` on.
pub(super) fn wiring(host: &Host<Gated>, trust: &TrustTable, selection: &Selection) -> Wiring {
    let authorities: HashSet<&'static str> = host.authorities.iter().copied().collect();
    Wiring::compute(
        WiringInput {
            producers: host
                .modules
                .iter()
                .map(|m| (m.name, m.produces.as_slice()))
                .collect(),
            externals: host
                .externals
                .iter()
                .flat_map(|(_, s)| s.iter().map(String::as_str))
                .collect(),
            directory: host.directory,
            authorities: &authorities,
            trust,
            over_wire: host.nats_url.is_some(),
        },
        |name| selection.is_enabled(name),
    )
}

/// In declaration order.
fn unwired_of(m: &PendingModule, wiring: &Wiring) -> Vec<String> {
    let mut seen = HashSet::new();
    m.consumer_meta
        .iter()
        .map(|c| c.name)
        .filter(|s| !wiring.is_wired(s) && seen.insert(*s))
        .map(String::from)
        .collect()
}

pub(super) fn log_unwired(modules: &[PendingModule], wiring: &Wiring, selection: &Selection) {
    let lines: Vec<String> = modules
        .iter()
        .filter(|m| selection.is_enabled(m.name))
        .flat_map(|m| {
            unwired_of(m, wiring)
                .into_iter()
                .map(move |s| format!("{} <- {s}", m.name))
        })
        .collect();
    if !lines.is_empty() {
        tracing::info!(
            edges = %lines.join(", "),
            "optional edges unwired: no producer reaches this instance; dependent \
             features stand down"
        );
    }
}

pub(super) struct ContractGraph {
    pub(super) contracts: Vec<ContractSummary>,
    /// event name → producing module, for namespaced name resolution. A
    /// domain event has exactly one producer in a host.
    pub(super) producer_of: HashMap<&'static str, &'static str>,
}

/// A required consumer without a producer in the product or a declared
/// external fails the boot.
pub(super) fn contract_graph(
    host: &Host<Gated>,
    wiring: &Wiring,
    selection: &Selection,
) -> anyhow::Result<ContractGraph> {
    let mut produced: HashSet<&str> = HashSet::new();
    let mut producer_of: HashMap<&'static str, &'static str> = HashMap::new();
    let mut contracts: Vec<ContractSummary> = Vec::new();
    for m in &host.modules {
        produced.extend(m.produces.iter().copied());
        for name in &m.produces {
            match producer_of.insert(name, m.name) {
                // Shared records are not namespaced, and trust guards who
                // may publish them.
                Some(other) if other != m.name && !name.starts_with("omale.") => {
                    let (a, b) = if other < m.name {
                        (other, m.name)
                    } else {
                        (m.name, other)
                    };
                    anyhow::bail!(
                        "event name '{name}' is produced by both '{a}' and '{b}': event names \
                         must be unique in a host (rename one, e.g. 'book.created')"
                    );
                }
                _ => {}
            }
        }
        contracts.push(contract_summary(m, wiring));
    }
    let external_names: HashSet<&str> = host
        .externals
        .iter()
        .flat_map(|(_, names)| names.iter().map(String::as_str))
        .collect();
    let edges = RequiredEdges {
        host,
        selection,
        produced: &produced,
        external_names: &external_names,
        producer_of: &producer_of,
    };
    for m in &host.modules {
        for c in m
            .consumer_meta
            .iter()
            .filter(|c| c.necessity == Necessity::Required)
        {
            edges.check(m.name, c)?;
        }
    }
    Ok(ContractGraph {
        contracts,
        producer_of,
    })
}

fn contract_summary(m: &PendingModule, wiring: &Wiring) -> ContractSummary {
    let consumed = |replica: bool| -> Vec<String> {
        m.consumer_meta
            .iter()
            .filter(|c| c.replica == replica)
            .map(|c| c.name.to_string())
            .collect()
    };
    ContractSummary {
        module: m.name.to_string(),
        produces: m.produces.iter().map(|s| s.to_string()).collect(),
        produces_schemas: m
            .produces_schemas
            .iter()
            .map(|(s, sch)| (s.to_string(), sch.clone()))
            .collect(),
        consumes: consumed(false),
        replicates: consumed(true),
        unwired: unwired_of(m, wiring),
    }
}

struct RequiredEdges<'a> {
    host: &'a Host<Gated>,
    selection: &'a Selection,
    produced: &'a HashSet<&'a str>,
    external_names: &'a HashSet<&'a str>,
    producer_of: &'a HashMap<&'static str, &'static str>,
}

impl RequiredEdges<'_> {
    fn check(&self, module: &str, c: &ConsumerMeta) -> anyhow::Result<()> {
        let event = c.name;
        if !self.produced.contains(event) && !self.external_names.contains(event) {
            let group = if c.replica { "replicates" } else { "consumes" };
            anyhow::bail!(
                "module '{module}' consumes '{event}', but no module composed in this host \
                 produces it: add the producing module (.module(...)), declare it external \
                 (.external(...)), or mark the edge optional in contract! \
                 ({group}: [optional {}])",
                c.type_name
            );
        }
        // The in-process bus cannot reach a module running in another
        // instance. An optional consumer already tolerates a missing
        // producer; only required edges need the wire.
        if !self.selection.is_enabled(module) || self.host.nats_url.is_some() {
            return Ok(());
        }
        if let Some(producer) = self.producer_of.get(event) {
            if !self.selection.is_enabled(producer) {
                anyhow::bail!(
                    "module '{module}' consumes '{event}' produced by '{producer}', which is \
                     not in this instance's module selection; cross-instance delivery \
                     needs the event plane over NATS (feature \"nats\", Host::nats(...))"
                );
            }
        }
        Ok(())
    }
}

pub(super) fn warn_unconsumed(modules: &[PendingModule]) {
    let mut consumed: HashSet<&str> = modules
        .iter()
        .flat_map(|m| m.consumer_meta.iter().map(|c| c.name))
        .collect();
    consumed.insert(MembershipChanged::NAME);
    consumed.insert(Grant::NAME);
    for m in modules {
        for p in &m.produces {
            if !consumed.contains(p) {
                tracing::warn!(module = m.name, subject = p, "produced but unconsumed");
            }
        }
    }
}

/// Such a producer's records are rejected everywhere, which is easy to miss
/// without a boot warning.
pub(super) fn warn_untrusted_producers(host: &Host<Gated>, trust: &TrustTable) {
    for m in &host.modules {
        for p in &m.produces {
            if let Some(why) = untrusted_reason(host, m.name, trust.of(p)) {
                tracing::warn!(module = m.name, subject = p, "{why}");
            }
        }
    }
}

fn untrusted_reason(
    host: &Host<Gated>,
    module: crate::module::ModuleId,
    trust: Trust,
) -> Option<&'static str> {
    match trust {
        Trust::Authorities if !host.authorities.contains(&module) => Some(
            "produces an authority record but is not in .authorities([...]); \
             its records will be rejected everywhere",
        ),
        Trust::Directory if host.directory != Some(module) => Some(
            "produces a directory record but is not the declared \
             .directory(...); its records will be rejected everywhere",
        ),
        _ => None,
    }
}
