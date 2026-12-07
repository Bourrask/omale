//! Which events can reach this instance, answered once at boot: a module
//! with an optional edge can stand a feature down when the product composes no
//! producer for it. A subject counts as wired only from a producer the host
//! trusts for it and that the event plane can reach (enabled here, or any
//! instance over NATS), or when declared `.external(...)`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::events::Trust;

/// Subjects nobody declares trust anyone.
#[derive(Debug, Default, Clone)]
pub(crate) struct TrustTable {
    trust: HashMap<&'static str, Trust>,
}

impl TrustTable {
    /// A type naming a trusted subject with a weaker trust would let its
    /// module read forged records; any disagreement fails the boot.
    pub(crate) fn build<'a>(
        decls: impl IntoIterator<Item = (&'a str, &'static str, Trust)>,
    ) -> anyhow::Result<Self> {
        let mut by_subject: BTreeMap<&'static str, BTreeMap<Trust, BTreeSet<&'a str>>> =
            BTreeMap::new();
        for (declarer, subject, trust) in decls {
            by_subject
                .entry(subject)
                .or_default()
                .entry(trust)
                .or_default()
                .insert(declarer);
        }
        let mut conflicts = Vec::new();
        for (subject, trusts) in &by_subject {
            if trusts.len() > 1 {
                let named: Vec<String> = trusts
                    .iter()
                    .map(|(trust, who)| {
                        format!(
                            "{trust:?} by {}",
                            who.iter().copied().collect::<Vec<_>>().join(", ")
                        )
                    })
                    .collect();
                conflicts.push(format!("'{subject}': {}", named.join("; ")));
            }
        }
        if !conflicts.is_empty() {
            anyhow::bail!(
                "event types disagree on whose records to believe (Event::TRUST) — \
                 every type naming a subject must declare the same trust: {}",
                conflicts.join(" | ")
            );
        }
        Ok(Self {
            trust: by_subject
                .into_iter()
                .filter_map(|(subject, trusts)| Some((subject, *trusts.keys().next()?)))
                .collect(),
        })
    }

    /// `subject` is relative, as `E::SUBJECT` spells it.
    pub(crate) fn of(&self, subject: &str) -> Trust {
        self.trust.get(subject).copied().unwrap_or_default()
    }
}

/// Subjects are relative, as `E::SUBJECT` spells them.
#[derive(Debug, Default, Clone)]
pub(crate) struct Wiring {
    wired: HashSet<String>,
}

pub(crate) struct WiringInput<'a> {
    /// Every registered module, enabled here or not: over NATS a producer in
    /// another instance counts.
    pub producers: Vec<(&'a str, &'a [&'static str])>,
    pub externals: Vec<&'a str>,
    pub directory: Option<&'a str>,
    pub processors: &'a HashSet<&'static str>,
    pub trust: &'a TrustTable,
    /// The event plane runs over NATS.
    pub over_wire: bool,
}

impl Wiring {
    pub(crate) fn compute(input: WiringInput<'_>, enabled_here: impl Fn(&str) -> bool) -> Self {
        let mut wired: HashSet<String> = input.externals.iter().map(|s| s.to_string()).collect();
        for (module, subjects) in &input.producers {
            let reachable = input.over_wire || enabled_here(module);
            if !reachable {
                continue;
            }
            for subject in subjects.iter() {
                let trusted = match input.trust.of(subject) {
                    Trust::Any => true,
                    Trust::Processors => input.processors.contains(module),
                    Trust::Directory => input.directory == Some(*module),
                };
                if trusted {
                    wired.insert(subject.to_string());
                }
            }
        }
        Self { wired }
    }

    pub fn is_wired(&self, subject: &str) -> bool {
        self.wired.contains(subject)
    }

    /// In order, deduplicated.
    pub(crate) fn missing(&self, required: &[&'static str]) -> Vec<&'static str> {
        let mut seen = BTreeSet::new();
        required
            .iter()
            .copied()
            .filter(|s| !self.is_wired(s) && seen.insert(*s))
            .collect()
    }
}

/// A `404`, as if the route were not mounted, but typed: a client can tell
/// a feature this composition lacks from a missing resource.
pub(crate) fn unwired_response(missing: &[&'static str]) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        http::StatusCode::NOT_FOUND,
        axum::Json(serde_json::json!({ "error": "unwired", "missing": missing })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, Grant, MembershipChanged};

    fn host_trust() -> TrustTable {
        TrustTable::build([
            ("omale-host", Grant::SUBJECT, Grant::TRUST),
            (
                "omale-host",
                MembershipChanged::SUBJECT,
                MembershipChanged::TRUST,
            ),
        ])
        .unwrap()
    }

    fn input<'a>(
        producers: Vec<(&'a str, &'a [&'static str])>,
        processors: &'a HashSet<&'static str>,
        trust: &'a TrustTable,
        over_wire: bool,
    ) -> WiringInput<'a> {
        WiringInput {
            producers,
            externals: vec!["ext.feed"],
            directory: Some("dir"),
            processors,
            trust,
            over_wire,
        }
    }

    #[test]
    fn a_registered_enabled_producer_wires() {
        let none = HashSet::new();
        let trust = host_trust();
        let w = Wiring::compute(
            input(vec![("pay", &["pay.paid"])], &none, &trust, false),
            |_| true,
        );
        assert!(w.is_wired("pay.paid"));
        assert!(w.is_wired("ext.feed"), "externals are wired");
        assert!(!w.is_wired("other"));
        assert_eq!(w.missing(&["pay.paid", "other", "other"]), ["other"]);
    }

    #[test]
    fn a_deselected_producer_wires_only_over_the_wire() {
        let none = HashSet::new();
        let trust = host_trust();
        let here = |m: &str| m != "pay";
        let local = Wiring::compute(
            input(vec![("pay", &["pay.paid"])], &none, &trust, false),
            here,
        );
        assert!(
            !local.is_wired("pay.paid"),
            "the in-process bus cannot bring it"
        );
        let nats = Wiring::compute(
            input(vec![("pay", &["pay.paid"])], &none, &trust, true),
            here,
        );
        assert!(
            nats.is_wired("pay.paid"),
            "another instance over NATS counts"
        );
    }

    #[test]
    fn records_wire_only_from_trusted_producers() {
        let none = HashSet::new();
        let trust = host_trust();
        let producers: Vec<(&str, &[&'static str])> = vec![
            ("biller", &[Grant::SUBJECT]),
            ("people", &[MembershipChanged::SUBJECT]),
        ];
        let w = Wiring::compute(input(producers.clone(), &none, &trust, false), |_| true);
        assert!(!w.is_wired(Grant::SUBJECT), "not a declared processor");
        assert!(!w.is_wired(MembershipChanged::SUBJECT), "not the directory");

        let processors: HashSet<&'static str> = ["biller"].into_iter().collect();
        let producers: Vec<(&str, &[&'static str])> = vec![
            ("biller", &[Grant::SUBJECT]),
            ("dir", &[MembershipChanged::SUBJECT]),
        ];
        let w = Wiring::compute(input(producers, &processors, &trust, false), |_| true);
        assert!(w.is_wired(Grant::SUBJECT));
        assert!(w.is_wired(MembershipChanged::SUBJECT));
    }

    #[test]
    fn trust_is_the_declared_one_and_declarations_must_agree() {
        let t = TrustTable::build([
            ("a", "x.paid", Trust::Processors),
            ("b", "x.paid", Trust::Processors),
            ("a", "x.note", Trust::Any),
        ])
        .unwrap();
        assert_eq!(t.of("x.paid"), Trust::Processors);
        assert_eq!(t.of("x.note"), Trust::Any);
        assert_eq!(t.of("undeclared"), Trust::Any);

        let err = TrustTable::build([
            ("a", "x.paid", Trust::Processors),
            ("b", "x.paid", Trust::Any),
            ("c", "x.paid", Trust::Any),
        ])
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("'x.paid': Any by b, c; Processors by a"),
            "{err}"
        );
    }
}
