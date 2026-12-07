//! The framework defines a record only when the host itself folds it; any
//! other shared record belongs in a crate of its own, since trust is
//! declared by the record type wherever it lives. Reads the sources.

use std::path::{Path, PathBuf};

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../omale/src")
}

fn source(rel: &str) -> String {
    let path = src_dir().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Every `.rs` file under `rel` (a directory of the core crate), concatenated.
fn sources(rel: &str) -> String {
    fn walk(dir: &Path, out: &mut String) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|x| x == "rs") {
                out.push_str(&std::fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut out = String::new();
    walk(&src_dir().join(rel), &mut out);
    out
}

fn records() -> String {
    source("entitlement/grant.rs") + &source("tenancy/membership.rs")
}

/// Type names after `impl Event for` in `src`.
fn events(src: &str) -> Vec<String> {
    src.match_indices("impl Event for ")
        .map(|(i, m)| {
            src[i + m.len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect()
        })
        .collect()
}

#[test]
fn every_framework_record_is_folded_by_the_host() {
    let records = records();
    let host = sources("host");
    let defined = events(&records);
    assert!(!defined.is_empty(), "the framework defines no record");
    let unfolded: Vec<_> = defined
        .iter()
        .filter(|e| !host.contains(&format!(".entry({e}::SUBJECT.to_string())")))
        .collect();
    assert!(
        unfolded.is_empty(),
        "the framework defines records no host fold reads: {unfolded:?} — they belong to the \
         module catalogue's own records crate (declare their trust with Event::TRUST)"
    );
}

#[test]
fn the_records_the_host_folds_stay() {
    let mut defined = events(&records());
    defined.sort();
    assert_eq!(defined, ["Grant", "MembershipChanged"]);
}

#[test]
fn no_subject_list_decides_trust() {
    let wiring = source("events/wiring.rs");
    let host = sources("host");
    for src in [&wiring, &host] {
        assert!(
            !src.contains("fn record_trust("),
            "trust is read from Event::TRUST, not a hard-coded subject list"
        );
    }
}
