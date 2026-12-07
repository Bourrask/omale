use std::path::Path;
use std::time::Duration;

use postgresql_embedded::{PostgreSQL, Settings, VersionReq};

use crate::bundle::install_from_bundle;
use crate::tzdata::adapt_tzdata;
use crate::unpack::register_extractor;

pub(crate) async fn boot(
    root: &Path,
    install: &Path,
    bundle: Option<&Path>,
    data: &Path,
    major: u64,
) -> anyhow::Result<PostgreSQL> {
    let mut settings = Settings {
        // `=N` pins the major; the exact minor is resolved once at install
        // time and found on disk (no network) afterwards.
        version: VersionReq::parse(&format!("={major}"))?,
        installation_dir: install.to_path_buf(),
        data_dir: data.to_path_buf(),
        password_file: root.join("password"),
        password: password(root)?,
        host: "127.0.0.1".to_string(),
        port: 0,
        temporary: false,
        // First-run initdb and old-cluster startups can exceed the 5s default.
        timeout: Some(Duration::from_secs(60)),
        ..Settings::default()
    };
    if let Some(bundle) = bundle {
        install_from_bundle(bundle, install, major).await?;
        // The major is on disk now, so setup finds it; should it look for a
        // release anyway, it fails on this instead of reaching the network.
        settings.releases_url = OFFLINE_RELEASES_URL.to_string();
    }
    // A download (no bundle) extracts through postgresql_archive: make that
    // keep the archive's links too.
    register_extractor();
    let mut server = PostgreSQL::new(settings);
    server.setup().await?;
    adapt_tzdata(&server.settings().installation_dir)?;
    server.start().await?;
    Ok(server)
}

/// Stands in for the release index while installing from a bundle: no
/// repository answers it, so a lookup fails at once.
const OFFLINE_RELEASES_URL: &str = "offline://bundle-only";

/// Reads the very file `initdb` consumes as `--pwfile`, so cluster and file
/// can never disagree.
pub(crate) fn password(root: &Path) -> anyhow::Result<String> {
    let path = root.join("password");
    if path.exists() {
        return Ok(std::fs::read_to_string(&path)?.trim().to_string());
    }
    let generated = uuid::Uuid::new_v4().simple().to_string();
    std::fs::write(&path, &generated)?;
    Ok(generated)
}
