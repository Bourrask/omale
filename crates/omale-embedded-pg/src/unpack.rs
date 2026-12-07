use std::path::{Path, PathBuf};

/// Routes the extraction `postgresql_embedded` runs for a downloaded major
/// through [`unpack_archive`]; registered extractors take precedence over
/// the built-in one.
pub(crate) fn register_extractor() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let registered = postgresql_archive::extractor::registry::register(
            |url| Ok(url.starts_with(postgresql_archive::configuration::theseus::URL)),
            registry_extract,
        );
        if let Err(e) = registered {
            tracing::warn!(error = %e, "could not register the postgres archive extractor");
        }
    });
}

#[expect(clippy::ptr_arg, reason = "the registry's extractor signature")]
fn registry_extract(
    bytes: &Vec<u8>,
    dirs: &postgresql_archive::extractor::ExtractDirectories,
) -> postgresql_archive::Result<Vec<PathBuf>> {
    let out = dirs.get_path(".")?;
    unpack_archive(bytes, &out)
        .map_err(|e| postgresql_archive::Error::Unexpected(format!("{e:#}")))?;
    Ok(Vec::new())
}

/// Not postgresql_archive 0.21's extractor: it drops tar hard-link entries,
/// and the server's own tzdata aliases (`UTC` → `UCT`, …) are hard links; a
/// missing `UTC` fails every session's `TimeZone=UTC`.
///
/// Entries escaping `out` are refused. Links are made once all files are out,
/// so their order in the archive does not matter. The archive is unpacked
/// beside `out` and renamed into place, so a crash never leaves a half
/// install.
pub(crate) fn unpack_archive(bytes: &[u8], out: &Path) -> anyhow::Result<()> {
    use anyhow::Context as _;

    if out.exists() {
        return Ok(());
    }
    let parent = out
        .parent()
        .with_context(|| format!("no parent directory for {}", out.display()))?;
    std::fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".unpack-{}", uuid::Uuid::new_v4().simple()));
    let unpacked = unpack_into(bytes, &staging);
    let result = unpacked.and_then(|()| {
        match std::fs::rename(&staging, out) {
            // Another process installed it first.
            Err(_) if out.exists() => Ok(()),
            other => Ok(other?),
        }
    });
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result.with_context(|| format!("unpacking postgres into {}", out.display()))
}

/// Links found while extracting, made only once every file is out.
#[derive(Default)]
struct Links {
    hard: Vec<(PathBuf, PathBuf)>,
    soft: Vec<(PathBuf, PathBuf)>,
}

fn unpack_into(bytes: &[u8], staging: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(staging)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    archive.set_preserve_permissions(true);
    let mut links = Links::default();
    for entry in archive.entries()? {
        extract_entry(&mut entry?, staging, &mut links)?;
    }
    make_hard_links(links.hard)?;
    make_soft_links(links.soft, staging)
}

/// Strips the release's top-level directory, refusing anything that would
/// land outside the install.
fn inside_install(path: &Path) -> anyhow::Result<PathBuf> {
    use std::path::Component;

    let mut components = path.components();
    components.next();
    let rest: PathBuf = components.collect();
    anyhow::ensure!(
        rest.components().all(|c| matches!(c, Component::Normal(_))),
        "archive entry {} leaves the install directory",
        path.display()
    );
    Ok(rest)
}

fn extract_entry<R: std::io::Read>(
    entry: &mut tar::Entry<'_, R>,
    staging: &Path,
    links: &mut Links,
) -> anyhow::Result<()> {
    use anyhow::Context as _;

    let path = entry.path()?.into_owned();
    let rest = inside_install(&path)?;
    if rest.as_os_str().is_empty() {
        return Ok(());
    }
    let dst = staging.join(&rest);
    let kind = entry.header().entry_type();
    if kind.is_dir() {
        std::fs::create_dir_all(&dst)?;
    } else if kind.is_file() {
        create_parent(&dst)?;
        entry
            .unpack(&dst)
            .with_context(|| format!("unpacking {}", path.display()))?;
    } else if kind.is_hard_link() || kind.is_symlink() {
        let target = entry
            .link_name()?
            .with_context(|| format!("link {} has no target", path.display()))?
            .into_owned();
        if kind.is_hard_link() {
            links
                .hard
                .push((dst, staging.join(inside_install(&target)?)));
        } else {
            links.soft.push((dst, target));
        }
    }
    Ok(())
}

fn create_parent(path: &Path) -> std::io::Result<()> {
    match path.parent() {
        Some(dir) => std::fs::create_dir_all(dir),
        None => Ok(()),
    }
}

fn make_hard_links(hard: Vec<(PathBuf, PathBuf)>) -> anyhow::Result<()> {
    use anyhow::Context as _;

    for (dst, src) in hard {
        create_parent(&dst)?;
        if std::fs::hard_link(&src, &dst).is_err() {
            std::fs::copy(&src, &dst)
                .with_context(|| format!("linking {} to {}", dst.display(), src.display()))?;
        }
    }
    Ok(())
}

fn make_soft_links(soft: Vec<(PathBuf, PathBuf)>, staging: &Path) -> anyhow::Result<()> {
    for (dst, target) in soft {
        create_parent(&dst)?;
        soft_link(&target, &dst, staging)?;
    }
    Ok(())
}

#[cfg(unix)]
fn soft_link(target: &Path, dst: &Path, _staging: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, dst)
}

/// Without symlinks, a copy of a file target is the closest stand-in.
#[cfg(not(unix))]
fn soft_link(target: &Path, dst: &Path, staging: &Path) -> std::io::Result<()> {
    let src = dst.parent().unwrap_or(staging).join(target);
    if src.is_file() {
        std::fs::copy(&src, dst)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{install_from_bundle, TARGET};

    /// The shape of real releases: one top-level directory, tzdata aliases
    /// as tar hard links (`share/timezone/UTC` → `UCT`), a symlink in `bin/`.
    fn archive_with_links(top: &str) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut dir = |path: &str| {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Directory);
            header.set_mode(0o755);
            header.set_size(0);
            builder
                .append_data(&mut header, format!("{top}/{path}"), std::io::empty())
                .unwrap();
        };
        dir("");
        dir("bin");
        dir("share");
        dir("share/timezone");
        let mut file = |path: &str, mode: u32, body: &[u8]| {
            let mut header = tar::Header::new_gnu();
            header.set_mode(mode);
            header.set_size(body.len() as u64);
            builder
                .append_data(&mut header, format!("{top}/{path}"), body)
                .unwrap();
        };
        file("bin/postgres", 0o755, b"#!/bin/sh\n");
        file("share/timezone/UCT", 0o644, b"TZif-utc");
        let mut link = |kind: tar::EntryType, path: &str, target: &str| {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(kind);
            header.set_mode(0o644);
            header.set_size(0);
            builder
                .append_link(&mut header, format!("{top}/{path}"), target)
                .unwrap();
        };
        // Hard-link names are archive paths, top-level directory included.
        link(
            tar::EntryType::Link,
            "share/timezone/UTC",
            &format!("{top}/share/timezone/UCT"),
        );
        // Symlink targets are relative to the link.
        link(tar::EntryType::Symlink, "bin/postmaster", "postgres");
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn assert_installed(dir: &Path) {
        assert_eq!(
            std::fs::read(dir.join("share/timezone/UTC")).unwrap(),
            b"TZif-utc",
            "hard-linked tzdata alias missing from {}",
            dir.display()
        );
        assert_eq!(
            std::fs::read(dir.join("bin/postmaster")).unwrap(),
            b"#!/bin/sh\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("bin/postgres"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "executable bit lost");
        }
    }

    #[tokio::test]
    async fn bundle_install_keeps_hard_and_symbolic_links() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = tmp.path().join("bundle");
        let install = tmp.path().join("pg");
        std::fs::create_dir_all(&bundle).unwrap();
        let top = format!("postgresql-17.0.1-{TARGET}");
        std::fs::write(
            bundle.join(format!("{top}.tar.gz")),
            archive_with_links(&top),
        )
        .unwrap();

        install_from_bundle(&bundle, &install, 17).await.unwrap();

        assert_installed(&install.join("17.0.1"));
    }

    #[tokio::test]
    async fn downloaded_installs_keep_hard_and_symbolic_links() {
        register_extractor();
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("pg").join("17.0.1");
        postgresql_archive::extract(
            postgresql_archive::configuration::theseus::URL,
            &archive_with_links("postgresql-17.0.1-x"),
            &out,
        )
        .await
        .unwrap();

        assert_installed(&out);
    }
}
