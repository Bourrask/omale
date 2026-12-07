//! Throwaway test databases: one per `spawn`, dropped with its last handle
//! together with its module roles (panics included), both kept with
//! `OMALE_TEST_KEEP_DB=1`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// A throwaway database created by [`spawn`], dropped with its last handle.
pub(super) struct TestDb {
    pub(super) name: String,
    /// The owner connection (the server's maintenance database) that
    /// created it and drops it.
    pub(super) owner_url: String,
}

/// Databases this process created that some handle still keeps alive. A
/// [`spawn_on`] with their url joins the keep-alive.
pub(super) fn live_dbs() -> std::sync::MutexGuard<'static, HashMap<String, Weak<TestDb>>> {
    static LIVE: OnceLock<Mutex<HashMap<String, Weak<TestDb>>>> = OnceLock::new();
    LIVE.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// `OMALE_TEST_KEEP_DB` set to anything but empty / `0` / `false`.
fn keep_dbs() -> bool {
    std::env::var("OMALE_TEST_KEEP_DB")
        .map(|v| !matches!(v.trim(), "" | "0" | "false"))
        .unwrap_or(false)
}

impl Drop for TestDb {
    fn drop(&mut self) {
        live_dbs().remove(&self.name);
        if keep_dbs() {
            eprintln!(
                "omale: keeping test database {} (OMALE_TEST_KEEP_DB)",
                self.name
            );
            return;
        }
        // Synchronous, on a dedicated thread with its own runtime and
        // connection: this may run while the test's runtime is blocked on
        // us (current-thread), while unwinding from a panic, or after that
        // runtime has shut down. Never panic here (a panic while unwinding
        // aborts the process).
        let (name, owner_url) = (self.name.clone(), self.owner_url.clone());
        let dropped = std::thread::Builder::new()
            .name("omale-test-db-drop".into())
            .spawn(move || -> anyhow::Result<()> {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                rt.block_on(async {
                    tokio::time::timeout(
                        std::time::Duration::from_secs(30),
                        drop_database(&owner_url, &name),
                    )
                    .await
                    .map_err(|_| anyhow::anyhow!("timed out"))?
                })
            })
            .map_err(anyhow::Error::from)
            .and_then(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("drop thread panicked")))
            });
        if let Err(e) = dropped {
            eprintln!("omale: could not drop test database {}: {e:#}", self.name);
        }
    }
}

async fn drop_database(owner_url: &str, name: &str) -> anyhow::Result<()> {
    use sqlx::Connection;
    let mut conn = sqlx::PgConnection::connect(owner_url).await?;
    // FORCE: terminate whatever connections are left (pools still closing,
    // servers a test spawned).
    sqlx::query(&format!(r#"DROP DATABASE IF EXISTS "{name}" WITH (FORCE)"#))
        .execute(&mut conn)
        .await?;
    // Roles are cluster-wide and survive the database. Dropped after it: with
    // the database gone, nothing they owned or were granted is left to block
    // the drop.
    let roles: Vec<String> = sqlx::query_scalar(
        "SELECT r.rolname::text FROM pg_roles r \
         JOIN pg_shdescription d ON d.objoid = r.oid \
         AND d.classoid = 'pg_authid'::regclass \
         WHERE d.description = $1",
    )
    .bind(crate::storage::module_role_comment(name))
    .fetch_all(&mut conn)
    .await?;
    for role in roles {
        sqlx::query(&format!(r#"DROP ROLE IF EXISTS "{role}""#))
            .execute(&mut conn)
            .await?;
    }
    conn.close().await?;
    Ok(())
}

/// A test database's url, as [`TestApp::database_url`](super::TestApp::database_url) hands it out. Reads
/// as a `&str` (`Deref`, `Display`, `Into<String>`), and keeps a
/// `spawn`-created database alive while held: the restart pattern
/// `let url = first.database_url(); drop(first); spawn_on(host, &url)` finds
/// the database still there. Converting it into a `String` lets go.
#[derive(Clone)]
pub struct TestDbUrl {
    pub(super) url: String,
    pub(super) _db: Option<Arc<TestDb>>,
}

impl std::ops::Deref for TestDbUrl {
    type Target = str;
    fn deref(&self) -> &str {
        &self.url
    }
}

impl AsRef<str> for TestDbUrl {
    fn as_ref(&self) -> &str {
        &self.url
    }
}

impl std::fmt::Display for TestDbUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.url)
    }
}

impl std::fmt::Debug for TestDbUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.url, f)
    }
}

impl From<TestDbUrl> for String {
    fn from(u: TestDbUrl) -> String {
        u.url
    }
}

impl From<&TestDbUrl> for String {
    fn from(u: &TestDbUrl) -> String {
        u.url.clone()
    }
}

pub(super) fn operator_url() -> String {
    std::env::var("OMALE_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://omale:omale@127.0.0.1:5433/postgres".to_string())
}
