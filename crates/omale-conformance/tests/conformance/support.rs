//! Helpers several test modules share.

use std::collections::{BTreeMap, BTreeSet};

use omale::{Access, Grant, GrantSubject, Module, Requirements};

/// The built-UI fixture (`tests/fixtures/ui-dist`): a Vite build manifest,
/// an entry, hash-named assets.
pub static UI: omale::Dir = omale::include_dir!("$CARGO_MANIFEST_DIR/tests/fixtures/ui-dist");

/// The test Postgres server, as the superuser the suite connects as.
pub fn server_url() -> String {
    std::env::var("OMALE_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://omale:omale@127.0.0.1:5433/postgres".into())
}

/// A feature nobody has unless a grant covers it.
pub fn paid(feature: &str) -> Requirements {
    Requirements::feature(feature).when_unclaimed(Access::None)
}

/// An authority grant of `features` (source `billing`).
pub fn grant(subject: GrantSubject, features: &[&str]) -> Grant {
    Grant {
        subject,
        features: features
            .iter()
            .map(|f| f.to_string())
            .collect::<BTreeSet<_>>(),
        limits: BTreeMap::new(),
        valid_until: None,
        source: "billing".to_string(),
    }
}

pub fn free_addr() -> anyhow::Result<std::net::SocketAddr> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?)
}

pub struct Quiet;

impl Module for Quiet {
    type Config = ();
    fn name(&self) -> &'static str {
        "quiet"
    }
}
