use std::path::{Path, PathBuf};

use postgresql_embedded::VersionReq;

use crate::unpack::unpack_archive;

/// The platform part of a bundled archive's name.
pub(crate) const TARGET: &str = env!("OMALE_EMBEDDED_PG_TARGET");

/// Downloads the newest release of each major for this build's platform into
/// `dir`, named as [`DbOptions::bundle`](crate::DbOptions::bundle) expects;
/// run it at packaging time, then ship `dir` with the app. A major already in
/// `dir` is not fetched again. Returns one archive path per major.
pub async fn fetch_bundle(dir: &Path, majors: &[u64]) -> anyhow::Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut archives = Vec::new();
    for &major in majors {
        if let Some(BundledArchive { path, .. }) = bundled_archive(dir, major)? {
            archives.push(path);
            continue;
        }
        // Checked against the release's published sha256 on download.
        let (version, bytes) = postgresql_archive::get_archive(
            postgresql_archive::configuration::theseus::URL,
            &VersionReq::parse(&format!("={major}"))?,
        )
        .await?;
        let path = dir.join(format!("postgresql-{version}-{TARGET}.tar.gz"));
        // Written aside, then renamed: an interrupted fetch never passes for
        // an archive.
        let partial = dir.join(format!(".postgresql-{version}.partial"));
        std::fs::write(&partial, &bytes)?;
        std::fs::rename(&partial, &path)?;
        tracing::info!(archive = %path.display(), "fetched postgres archive");
        archives.push(path);
    }
    Ok(archives)
}

struct BundledArchive {
    version: postgresql_embedded::Version,
    path: PathBuf,
}

fn bundled_archive(bundle: &Path, major: u64) -> anyhow::Result<Option<BundledArchive>> {
    let suffix = format!("-{TARGET}.tar.gz");
    let mut best: Option<BundledArchive> = None;
    for entry in std::fs::read_dir(bundle)
        .map_err(|e| anyhow::anyhow!("postgres bundle {}: {e}", bundle.display()))?
    {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(version) = name
            .strip_prefix("postgresql-")
            .and_then(|rest| rest.strip_suffix(&suffix))
            .and_then(|v| postgresql_embedded::Version::parse(v).ok())
        else {
            continue;
        };
        if version.major == major && best.as_ref().is_none_or(|b| version > b.version) {
            best = Some(BundledArchive { version, path });
        }
    }
    Ok(best)
}

pub(crate) async fn install_from_bundle(
    bundle: &Path,
    install: &Path,
    major: u64,
) -> anyhow::Result<()> {
    let installed = std::fs::read_dir(install)
        .into_iter()
        .flatten()
        .any(|entry| {
            entry.ok().is_some_and(|e| {
                e.path().is_dir()
                    && postgresql_embedded::Version::parse(&e.file_name().to_string_lossy())
                        .is_ok_and(|v| v.major == major)
            })
        });
    if installed {
        return Ok(());
    }
    let Some(BundledArchive {
        version,
        path: archive,
    }) = bundled_archive(bundle, major)?
    else {
        anyhow::bail!(
            "no Postgres {major} for {TARGET} in the bundle {} (expected \
             postgresql-{major}.<minor>.<patch>-{TARGET}.tar.gz, see fetch_bundle); offline \
             installs never download",
            bundle.display()
        );
    };
    tracing::info!(archive = %archive.display(), "installing postgres from the bundle");
    let bytes = std::fs::read(&archive)?;
    let out = install.join(version.to_string());
    tokio::task::spawn_blocking(move || unpack_archive(&bytes, &out)).await??;
    Ok(())
}
