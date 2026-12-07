use std::path::Path;

use crate::server::{boot, password};

const DATA: &str = "data";
const STAGING: &str = "data-next";

/// Where the server binaries for any major come from.
#[derive(Clone, Copy)]
struct Installs<'a> {
    root: &'a Path,
    install: &'a Path,
    bundle: Option<&'a Path>,
}

/// Dump with the old binaries, restore into a fresh cluster with the new
/// ones, then swap, keeping the old cluster as `backup-v<from>`.
pub(crate) async fn upgrade(
    root: &Path,
    install: &Path,
    bundle: Option<&Path>,
    from: u64,
    to: u64,
) -> anyhow::Result<()> {
    tracing::info!(from, to, root = %root.display(), "upgrading embedded postgres");
    let installs = Installs {
        root,
        install,
        bundle,
    };
    let dump = root.join("upgrade-dump.sql");
    stage(installs, from, to, &dump).await?;
    swap_in(root, from)?;
    let _ = std::fs::remove_file(&dump);
    Ok(())
}

/// Ordered for the crash recovery in `EmbeddedDb::start`: the old cluster
/// becomes the backup before the staged one goes live.
fn swap_in(root: &Path, from: u64) -> std::io::Result<()> {
    let (data, staging) = (root.join(DATA), root.join(STAGING));
    let backup = root.join(format!("backup-v{from}"));
    if backup.exists() {
        std::fs::remove_dir_all(&backup)?;
    }
    std::fs::rename(&data, &backup)?;
    std::fs::rename(&staging, &data)?;
    tracing::info!(backup = %backup.display(), "embedded postgres upgraded");
    Ok(())
}

/// Leaves the live cluster untouched: the new one is built beside it.
async fn stage(installs: Installs<'_>, from: u64, to: u64, dump: &Path) -> anyhow::Result<()> {
    let pw = password(installs.root)?;
    dump_cluster(installs, &installs.root.join(DATA), from, dump, &pw).await?;
    restore_cluster(installs, &installs.root.join(STAGING), to, dump, &pw).await
}

async fn dump_cluster(
    installs: Installs<'_>,
    data: &Path,
    major: u64,
    dump: &Path,
    pw: &str,
) -> anyhow::Result<()> {
    let old = boot(
        installs.root,
        installs.install,
        installs.bundle,
        data,
        major,
    )
    .await?;
    let port = old.settings().port.to_string();
    run(
        std::process::Command::new(old.settings().binary_dir().join("pg_dumpall"))
            .args(["-h", "127.0.0.1", "-p", &port, "-U", "postgres"])
            .arg("--file")
            .arg(dump)
            .env("PGPASSWORD", pw),
        "pg_dumpall",
    )?;
    old.stop().await?;
    Ok(())
}

/// Errors for pre-existing bootstrap objects (the postgres role) are
/// expected; psql continues past them.
async fn restore_cluster(
    installs: Installs<'_>,
    data: &Path,
    major: u64,
    dump: &Path,
    pw: &str,
) -> anyhow::Result<()> {
    let new = boot(
        installs.root,
        installs.install,
        installs.bundle,
        data,
        major,
    )
    .await?;
    let port = new.settings().port.to_string();
    run(
        std::process::Command::new(new.settings().binary_dir().join("psql"))
            .args([
                "-h",
                "127.0.0.1",
                "-p",
                &port,
                "-U",
                "postgres",
                "-d",
                "postgres",
            ])
            .arg("--file")
            .arg(dump)
            .env("PGPASSWORD", pw),
        "psql (restore)",
    )?;
    new.stop().await?;
    Ok(())
}

fn run(cmd: &mut std::process::Command, what: &str) -> anyhow::Result<()> {
    let output = cmd.output()?;
    anyhow::ensure!(
        output.status.success(),
        "{what} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
