//! Every boot installs from a bundle (`$OMALE_EMBEDDED_PG_TEST_BUNDLE`), the
//! offline posture shipped builds use. `#[ignore]` because the tests take
//! minutes and Postgres refuses to run as root; `just test-embedded-pg` runs
//! them with no network at all.

use std::path::{Path, PathBuf};

use omale_embedded_pg::{DbOptions, EmbeddedDb};

const OLD_MAJOR: u64 = 16;
const NEW_MAJOR: u64 = 17;

/// The archive directory every boot installs from; fetched only for a major
/// it lacks (so with the bundle prefilled, nothing here touches the network).
async fn bundle() -> anyhow::Result<PathBuf> {
    let dir = std::env::var_os("OMALE_EMBEDDED_PG_TEST_BUNDLE")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("omale-embedded-pg-test-bundle"));
    omale_embedded_pg::fetch_bundle(&dir, &[OLD_MAJOR, NEW_MAJOR]).await?;
    Ok(dir)
}

fn opts(root: &Path, major: u64, bundle: &Path) -> DbOptions {
    DbOptions {
        root: root.to_path_buf(),
        pinned_major: major,
        database: "app".to_string(),
        // `<root>/pg`: each test installs from the bundle afresh.
        install_dir: None,
        bundle: Some(bundle.to_path_buf()),
    }
}

async fn write_note(url: &str, text: &str) -> anyhow::Result<()> {
    let pool = sqlx::PgPool::connect(url).await?;
    sqlx::raw_sql("CREATE TABLE IF NOT EXISTS notes (t TEXT NOT NULL)")
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO notes (t) VALUES ($1)")
        .bind(text)
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}

async fn notes(url: &str) -> anyhow::Result<Vec<String>> {
    let pool = sqlx::PgPool::connect(url).await?;
    let rows: Vec<(String,)> = sqlx::query_as("SELECT t FROM notes ORDER BY t")
        .fetch_all(&pool)
        .await?;
    pool.close().await;
    Ok(rows.into_iter().map(|(t,)| t).collect())
}

#[tokio::test]
#[ignore = "runs postgres; via `just test-embedded-pg`"]
async fn fresh_init_and_reopen_keep_data() -> anyhow::Result<()> {
    let bundle = bundle().await?;
    let root = tempfile::tempdir()?;

    let db = EmbeddedDb::start(opts(root.path(), NEW_MAJOR, &bundle)).await?;
    write_note(db.url(), "hello").await?;
    db.shutdown().await?;

    let db = EmbeddedDb::start(opts(root.path(), NEW_MAJOR, &bundle)).await?;
    assert_eq!(notes(db.url()).await?, ["hello"]);
    db.shutdown().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "runs two postgres majors; via `just test-embedded-pg`"]
async fn a_major_bump_migrates_the_cluster_and_keeps_a_backup() -> anyhow::Result<()> {
    let bundle = bundle().await?;
    let root = tempfile::tempdir()?;

    // The install a customer has been running.
    let db = EmbeddedDb::start(opts(root.path(), OLD_MAJOR, &bundle)).await?;
    write_note(db.url(), "precious").await?;
    db.shutdown().await?;

    // The app update ships a newer pinned major: same entry point, the
    // upgrade path runs unattended before serving.
    let db = EmbeddedDb::start(opts(root.path(), NEW_MAJOR, &bundle)).await?;
    assert_eq!(notes(db.url()).await?, ["precious"]);
    db.shutdown().await?;

    let backup = root.path().join(format!("backup-v{OLD_MAJOR}"));
    assert!(
        backup.is_dir(),
        "old cluster retained until the user cleans up"
    );
    let live = std::fs::read_to_string(root.path().join("data").join("PG_VERSION"))?;
    assert_eq!(live.trim(), NEW_MAJOR.to_string());
    Ok(())
}

/// Offline means offline: a major the bundle lacks fails the boot, naming
/// what is missing, instead of falling back to a download.
#[tokio::test]
async fn a_major_missing_from_the_bundle_fails_instead_of_downloading() -> anyhow::Result<()> {
    let empty = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let Err(err) = EmbeddedDb::start(opts(root.path(), NEW_MAJOR, empty.path())).await else {
        anyhow::bail!("booted with an empty bundle");
    };
    let msg = format!("{err:#}");
    assert!(
        msg.contains(&format!("no Postgres {NEW_MAJOR}")) && msg.contains("never download"),
        "{msg}"
    );
    assert!(
        !root.path().join("pg").exists()
            || std::fs::read_dir(root.path().join("pg"))?.next().is_none(),
        "nothing installed"
    );
    Ok(())
}
