use std::path::{Path, PathBuf};

use postgresql_embedded::PostgreSQL;

use crate::server::boot;
use crate::upgrade::upgrade;

pub struct DbOptions {
    /// Everything the embedded server owns lives under it.
    pub root: PathBuf,
    /// Bumping it across app releases triggers the upgrade on the user's
    /// machine; a cluster newer than it fails the boot (no downgrade).
    pub pinned_major: u64,
    /// Created on first run.
    pub database: String,
    /// `None` means `<root>/pg`. Installs are keyed by version, so several
    /// instances (or test runs) can share one cache and download each major
    /// once.
    pub install_dir: Option<PathBuf>,
    /// A directory of archives named `postgresql-<version>-<target>.tar.gz`,
    /// typically filled by [`fetch_bundle`](crate::fetch_bundle) at packaging
    /// time. When set, a major is **never downloaded**: missing from the
    /// bundle, the boot fails. `None` downloads it on first use.
    pub bundle: Option<PathBuf>,
}

/// A running embedded Postgres. Hand [`EmbeddedDb::url`] to
/// `Host::database_url`, and call [`EmbeddedDb::shutdown`] on app exit.
pub struct EmbeddedDb {
    server: PostgreSQL,
    url: String,
}

impl EmbeddedDb {
    /// Runs the major upgrade first when the pinned major moved past the
    /// cluster's.
    pub async fn start(opts: DbOptions) -> anyhow::Result<Self> {
        let root = &opts.root;
        std::fs::create_dir_all(root)?;
        let install = opts.install_dir.clone().unwrap_or_else(|| root.join("pg"));
        let data = root.join("data");
        let staging = root.join("data-next");

        // Crash recovery for the swap below: a missing live cluster with a
        // staged one present means the previous upgrade finished and died
        // mid-swap — complete it. A staged dir *alongside* a live cluster is
        // an aborted attempt — discard it; the upgrade re-runs from scratch.
        if !data.exists() && staging.exists() {
            std::fs::rename(&staging, &data)?;
        } else if staging.exists() {
            std::fs::remove_dir_all(&staging)?;
        }

        if let Some(current) = cluster_major(&data)? {
            if current != opts.pinned_major {
                anyhow::ensure!(
                    current < opts.pinned_major,
                    "cluster at {} is major {current}, newer than the pinned {} — refusing \
                     to downgrade",
                    data.display(),
                    opts.pinned_major
                );
                upgrade(
                    root,
                    &install,
                    opts.bundle.as_deref(),
                    current,
                    opts.pinned_major,
                )
                .await?;
            }
        }

        let server = boot(
            root,
            &install,
            opts.bundle.as_deref(),
            &data,
            opts.pinned_major,
        )
        .await?;
        if !server.database_exists(&opts.database).await? {
            server.create_database(&opts.database).await?;
        }
        let url = server.settings().url(&opts.database);
        Ok(Self { server, url })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Dropping without this leaves the shutdown to the OS.
    pub async fn shutdown(self) -> anyhow::Result<()> {
        self.server.stop().await?;
        Ok(())
    }
}

fn cluster_major(data: &Path) -> anyhow::Result<Option<u64>> {
    let path = data.join("PG_VERSION");
    if !path.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)?;
    let major = text
        .trim()
        .split('.')
        .next()
        .unwrap_or_default()
        .parse::<u64>()
        .map_err(|_| anyhow::anyhow!("unparseable {}: {text:?}", path.display()))?;
    Ok(Some(major))
}
