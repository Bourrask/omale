//! Checks over the whole registered product, before any module is
//! provisioned: module names, declared resources, record trust, optional
//! wiring and the contract graph.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::settings::Selection;
use crate::entitlement::Grant;
use crate::events::wiring::{TrustTable, Wiring, WiringInput};
use crate::events::{Event, Necessity, Trust};
use crate::host::register::PendingModule;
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
/// subject declaring different trust fail the boot, so no module can name a
/// trusted subject through a type that trusts anyone.
pub(super) fn trust_table(modules: &[PendingModule]) -> anyhow::Result<TrustTable> {
    TrustTable::build(
        [
            ("omale-host", Grant::SUBJECT, Grant::TRUST),
            (
                "omale-host",
                MembershipChanged::SUBJECT,
                MembershipChanged::TRUST,
            ),
        ]
        .into_iter()
        .chain(modules.iter().flat_map(|m| {
            m.trust
                .iter()
                .map(move |(subject, t)| (m.name, *subject, *t))
        })),
    )
}

/// Which subjects can reach this instance. Computed before any module binds,
/// so `mc.wired::<E>()` is answerable from `routes()` on.
pub(super) fn wiring(host: &Host<Gated>, trust: &TrustTable, selection: &Selection) -> Wiring {
    let processors: HashSet<&'static str> = host.processors.iter().copied().collect();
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
            processors: &processors,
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
        .map(|c| c.subject)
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
            "optional edges unwired: no producer reaches this instance — dependent \
             features stand down"
        );
    }
}

pub(super) struct ContractGraph {
    pub(super) contracts: Vec<ContractSummary>,
    /// subject → producing module, for namespaced subject resolution. A
    /// subject has exactly one producer in a profile.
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
        for subject in &m.produces {
            producer_of.insert(subject, m.name);
        }
        contracts.push(ContractSummary {
            module: m.name.to_string(),
            produces: m.produces.iter().map(|s| s.to_string()).collect(),
            produces_schemas: m
                .produces_schemas
                .iter()
                .map(|(s, sch)| (s.to_string(), sch.clone()))
                .collect(),
            consumes: m
                .consumer_meta
                .iter()
                .filter(|c| !c.replica)
                .map(|c| c.subject.to_string())
                .collect(),
            replicates: m
                .consumer_meta
                .iter()
                .filter(|c| c.replica)
                .map(|c| c.subject.to_string())
                .collect(),
            unwired: unwired_of(m, wiring),
        });
    }
    let mut external_subjects: HashSet<String> = HashSet::new();
    for (_, subjects) in &host.externals {
        external_subjects.extend(subjects.iter().cloned());
    }
    for m in &host.modules {
        for c in &m.consumer_meta {
            let subject = c.subject;
            if c.necessity == Necessity::Required
                && !produced.contains(subject)
                && !external_subjects.contains(subject)
            {
                anyhow::bail!(
                    "module '{}' requires '{}' but nothing in this profile produces it \
                     (declare a producer module or .external(...))",
                    m.name,
                    subject
                );
            }
            // The in-process bus cannot reach a module running in another
            // instance. An optional consumer already tolerates a missing
            // producer, so only required edges need the wire.
            if c.necessity == Necessity::Required && selection.is_enabled(m.name) {
                if let Some(producer) = producer_of.get(subject) {
                    if !selection.is_enabled(producer) && host.nats_url.is_none() {
                        anyhow::bail!(
                            "module '{}' consumes '{}' produced by '{}', which is not in \
                             this instance's module selection — cross-instance delivery \
                             needs the event plane over NATS (feature \"nats\", \
                             Host::nats(...))",
                            m.name,
                            subject,
                            producer
                        );
                    }
                }
            }
        }
    }
    Ok(ContractGraph {
        contracts,
        producer_of,
    })
}

pub(super) fn warn_unconsumed(modules: &[PendingModule]) {
    let mut consumed: HashSet<&str> = modules
        .iter()
        .flat_map(|m| m.consumer_meta.iter().map(|c| c.subject))
        .collect();
    consumed.insert(MembershipChanged::SUBJECT);
    consumed.insert(Grant::SUBJECT);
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
            match trust.of(p) {
                Trust::Processors if !host.processors.contains(&m.name) => {
                    tracing::warn!(
                        module = m.name,
                        subject = p,
                        "produces a processor record but is not in .processors([...]) — \
                         its records will be rejected everywhere"
                    );
                }
                Trust::Directory if host.directory != Some(m.name) => {
                    tracing::warn!(
                        module = m.name,
                        subject = p,
                        "produces a directory record but is not the declared \
                         .directory(...) — its records will be rejected everywhere"
                    );
                }
                _ => {}
            }
        }
    }
}
