use std::fs::File;
use std::path::Path;

/// Serialises installs (exclusive) against builds (shared) across processes
/// and across every workspace root: a product's install walks its upstreams'
/// git checkouts through `cargo metadata`, while an upstream crate built from
/// such a checkout installs inside it. `root` does not pick the lock.
/// Processes on two machines sharing a mounted tree are not serialised.
pub struct Lock(#[allow(dead_code)] File);

impl Lock {
    pub fn exclusive(root: &Path) -> Lock {
        let f = open(root);
        f.lock().expect("lock the pnpm workspace");
        Lock(f)
    }

    pub fn shared(root: &Path) -> Lock {
        let f = open(root);
        f.lock_shared().expect("lock the pnpm workspace");
        Lock(f)
    }

    /// `None` when another holder has it.
    pub fn try_exclusive(root: &Path) -> Option<Lock> {
        let f = open(root);
        f.try_lock().ok().map(|()| Lock(f))
    }
}

/// In the temp dir, outside the tree: pnpm never deletes it and nothing
/// untracked lands in the repo.
fn open(_root: &Path) -> File {
    let path = std::env::temp_dir().join("omale-ui-build.lock");
    File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .unwrap_or_else(|e| panic!("open the install lock {}: {e}", path.display()))
}
