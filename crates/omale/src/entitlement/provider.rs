use std::sync::Arc;

use crate::tenancy::{OrgId, SubjectId};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FeatureId(pub String);

impl From<&str> for FeatureId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

/// One trait covers a whole install (`Deployment`: a licence, a rollout flag),
/// one user (`Subject`) and one org (`Org`). Deployment grants apply to
/// everyone: every check also consults them.
#[derive(Debug, Clone)]
pub enum CheckSubject {
    Deployment,
    Subject(SubjectId),
    Org { org: OrgId, subject: SubjectId },
}

#[derive(Debug, Clone)]
pub struct Check {
    pub subject: CheckSubject,
    pub feature: FeatureId,
}

/// What a provider can grant or cap. Deliberately no `None`: "grant nothing"
/// is `Abstain`, "forbid" is `Deny`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    ReadOnly,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    None,
    ReadOnly,
    Full,
}

impl From<Level> for Access {
    fn from(l: Level) -> Self {
        match l {
            Level::Full => Access::Full,
            Level::ReadOnly => Access::ReadOnly,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Verdict {
    Allow(Level),
    /// A ceiling whoever grants what: e.g. read-only after expiry
    /// survives composition with other providers.
    Cap(Level),
    /// A veto: wins over any grant.
    Deny(String),
    /// No opinion, which lets several providers each speak for their own
    /// features.
    Abstain,
}

/// For the operator UI and the debug console — humans, never enforcement.
#[derive(Debug, Clone)]
pub struct StatusLine {
    pub provider: String,
    pub line: String,
}

#[async_trait::async_trait]
pub trait Entitlement: Send + Sync + 'static {
    async fn check(&self, req: &Check) -> Verdict;

    fn status(&self) -> Vec<StatusLine> {
        Vec::new()
    }
}

/// Lets the host compose the product's provider into a `Providers` chain
/// next to the built-in grants provider.
#[async_trait::async_trait]
impl Entitlement for Arc<dyn Entitlement> {
    async fn check(&self, req: &Check) -> Verdict {
        (**self).check(req).await
    }
    fn status(&self) -> Vec<StatusLine> {
        (**self).status()
    }
}

/// The explicit "no gate": abstains on every check, and modules fall back to
/// their `when_unclaimed`. Having to write it makes an ungated product a
/// visible, reviewable choice.
pub struct Open;

#[async_trait::async_trait]
impl Entitlement for Open {
    async fn check(&self, _req: &Check) -> Verdict {
        Verdict::Abstain
    }
}

/// Combines several providers into the one `.entitlement(...)` the host
/// accepts. Any `Deny` denies; otherwise the most permissive `Allow` bounded
/// by the most restrictive `Cap`. With no `Allow`, a lone `Cap` stays a `Cap`
/// and still bounds the module's `when_unclaimed`.
#[derive(Default)]
pub struct Providers(Vec<Box<dyn Entitlement>>);

impl Providers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(mut self, p: impl Entitlement) -> Self {
        self.0.push(Box::new(p));
        self
    }
}

#[async_trait::async_trait]
impl Entitlement for Providers {
    async fn check(&self, req: &Check) -> Verdict {
        let mut best_allow: Option<Level> = None;
        let mut worst_cap: Option<Level> = None;
        for p in &self.0 {
            match p.check(req).await {
                Verdict::Deny(reason) => return Verdict::Deny(reason),
                Verdict::Allow(l) => {
                    best_allow = Some(best_allow.map_or(l, |b| b.max(l)));
                }
                Verdict::Cap(l) => {
                    worst_cap = Some(worst_cap.map_or(l, |w| w.min(l)));
                }
                Verdict::Abstain => {}
            }
        }
        match (best_allow, worst_cap) {
            (Some(a), Some(c)) => Verdict::Allow(a.min(c)),
            (Some(a), None) => Verdict::Allow(a),
            (None, Some(c)) => Verdict::Cap(c),
            (None, None) => Verdict::Abstain,
        }
    }

    fn status(&self) -> Vec<StatusLine> {
        self.0.iter().flat_map(|p| p.status()).collect()
    }
}

pub(crate) fn resolve(verdict: &Verdict, when_unclaimed: Access) -> Access {
    match verdict {
        Verdict::Deny(_) => Access::None,
        Verdict::Allow(l) => Access::from(*l),
        Verdict::Cap(l) => when_unclaimed.min(Access::from(*l)),
        Verdict::Abstain => when_unclaimed,
    }
}
