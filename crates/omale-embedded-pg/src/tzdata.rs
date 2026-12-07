use std::path::Path;

/// The server binaries compile in `/usr/share/zoneinfo`; on systems without
/// it (NixOS uses `/etc/zoneinfo`) every session dies on its `TimeZone=UTC`
/// startup parameter. Overwrites the compiled-in string with a NUL-padded
/// one of equal length, as nixpkgs patches store paths. Idempotent.
pub(crate) fn adapt_tzdata(install: &Path) -> anyhow::Result<()> {
    const COMPILED: &[u8] = b"/usr/share/zoneinfo\0";
    const REPLACEMENT: &[u8] = b"/etc/zoneinfo\0\0\0\0\0\0\0";
    if Path::new("/usr/share/zoneinfo").exists() || !Path::new("/etc/zoneinfo").exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(install.join("bin"))? {
        let path = entry?.path();
        let Ok(mut bytes) = std::fs::read(&path) else {
            continue;
        };
        let mut patched = false;
        let mut from = 0;
        while let Some(at) = find(&bytes[from..], COMPILED).map(|p| from + p) {
            bytes[at..at + REPLACEMENT.len()].copy_from_slice(REPLACEMENT);
            patched = true;
            from = at + REPLACEMENT.len();
        }
        if patched {
            std::fs::write(&path, &bytes)?;
            tracing::debug!(binary = %path.display(), "patched tzdata path to /etc/zoneinfo");
        }
    }
    Ok(())
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
