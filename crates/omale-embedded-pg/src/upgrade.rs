use std::path::Path;

use crate::server::{boot, password};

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
    let data = root.join("data");
    let staging = root.join("data-next");
    let dump = root.join("upgrade-dump.sql");
    let pw = password(root)?;

    let old = boot(root, install, bundle, &data, from).await?;
    let old_bin = old.settings().binary_dir();
    let port = old.settings().port.to_string();
    run(
        std::process::Command::new(old_bin.join("pg_dumpall"))
            .args(["-h", "127.0.0.1", "-p", &port, "-U", "postgres"])
            .arg("--file")
            .arg(&dump)
            .env("PGPASSWORD", &pw),
        "pg_dumpall",
    )?;
    old.stop().await?;

    // Errors for pre-existing bootstrap objects (the postgres role) are
    // expected; psql continues past them.
    let new = boot(root, install, bundle, &staging, to).await?;
    let new_bin = new.settings().binary_dir();
    let port = new.settings().port.to_string();
    run(
        std::process::Command::new(new_bin.join("psql"))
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
            .arg(&dump)
            .env("PGPASSWORD", &pw),
        "psql (restore)",
    )?;
    new.stop().await?;

    // Ordered for the crash recovery in `EmbeddedDb::start`: the old cluster
    // becomes the backup before the staged one goes live.
    let backup = root.join(format!("backup-v{from}"));
    if backup.exists() {
        std::fs::remove_dir_all(&backup)?;
    }
    std::fs::rename(&data, &backup)?;
    std::fs::rename(&staging, &data)?;
    let _ = std::fs::remove_file(&dump);
    tracing::info!(backup = %backup.display(), "embedded postgres upgraded");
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
