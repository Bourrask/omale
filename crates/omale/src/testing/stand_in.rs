use crate::entitlement::{Grant, GrantSubject};
use crate::module::Module;

use super::TestApp;

/// A module that only occupies a name: a test can declare it in
/// `.authorities([...])` or `.directory(...)` and inject its records with
/// [`TestApp::deliver`] or [`TestApp::grant`] without composing the real
/// module. The host refuses to boot on a name nothing composes; this
/// keeps that check meaningful in tests too.
pub struct StandIn(pub &'static str);

#[async_trait::async_trait]
impl Module for StandIn {
    type Config = ();
    fn name(&self) -> &'static str {
        self.0
    }
}

impl TestApp {
    /// Grants `features` to `subject` as `authority` would, through the same
    /// trusted delivery a real grant takes. `authority` must be listed in
    /// `.authorities([...])` and composed (a [`StandIn`] suffices).
    pub async fn grant(
        &self,
        authority: &str,
        subject: GrantSubject,
        features: &[&str],
    ) -> anyhow::Result<()> {
        let grant = Grant {
            subject,
            features: features.iter().map(|f| f.to_string()).collect(),
            limits: Default::default(),
            valid_until: None,
            source: authority.to_string(),
        };
        self.deliver(authority, &grant).await
    }
}
