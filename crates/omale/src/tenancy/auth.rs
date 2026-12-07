use http::request::Parts;

use super::{Listener, Subject, SubjectId};

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("invalid credentials: {0}")]
    Invalid(String),
    #[error("authenticator failure: {0}")]
    Internal(String),
}

/// The host runs the chain once per request; the first `Some` wins, and
/// `Ok(None)` abstains and the next authenticator is asked.
#[async_trait::async_trait]
pub trait Authenticator: Send + Sync + 'static {
    async fn authenticate(&self, parts: &Parts) -> Result<Option<Subject>, AuthError>;
}

/// Trusts an `X-Debug-Subject` header (default `dev`) and
/// `X-Debug-Operator: true`. On the operator listener the *default* subject is
/// an operator too: a browser can open the operator surface in development
/// without setting headers; an explicit `X-Debug-Subject` is never promoted.
///
/// Anyone can claim any identity: release builds refuse it from `OMALE_AUTH`,
/// and an explicit `.authenticator(DevAuthenticator::default())` belongs in
/// tests only.
pub struct DevAuthenticator {
    pub default_subject: Option<String>,
    pub promote_on_operator_listener: bool,
}

impl Default for DevAuthenticator {
    fn default() -> Self {
        Self {
            default_subject: Some("dev".to_string()),
            promote_on_operator_listener: true,
        }
    }
}

#[async_trait::async_trait]
impl Authenticator for DevAuthenticator {
    async fn authenticate(&self, parts: &Parts) -> Result<Option<Subject>, AuthError> {
        let explicit = parts
            .headers
            .get("x-debug-subject")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let promoted = explicit.is_none()
            && self.promote_on_operator_listener
            && parts.extensions.get::<Listener>() == Some(&Listener::Operator);
        let operator = promoted
            || parts
                .headers
                .get("x-debug-operator")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v == "true" || v == "1");
        Ok(explicit
            .or_else(|| self.default_subject.clone())
            .map(|id| Subject {
                id: SubjectId(id),
                operator,
            }))
    }
}

/// Every request resolves to the one local user, for single-user (desktop)
/// deployments.
pub struct SingleTenant {
    pub subject: String,
    pub operator: bool,
}

impl Default for SingleTenant {
    fn default() -> Self {
        Self {
            subject: "local".to_string(),
            operator: true,
        }
    }
}

#[async_trait::async_trait]
impl Authenticator for SingleTenant {
    async fn authenticate(&self, _parts: &Parts) -> Result<Option<Subject>, AuthError> {
        Ok(Some(Subject {
            id: SubjectId(self.subject.clone()),
            operator: self.operator,
        }))
    }
}

/// Trusts the identity headers set by a fronting oauth2-proxy (or any reverse
/// proxy terminating OIDC). Defaults: subject from `X-Forwarded-Email`, else
/// `X-Forwarded-User`; groups from `X-Forwarded-Groups` (comma-separated); no
/// operator group (nobody is an operator until one is configured).
///
/// **Trust boundary.** Run it only behind a proxy that authenticates every
/// request and strips these headers from client traffic: on a directly
/// exposed listener anyone can forge any identity, operator included.
/// [`trusted_peers`](Self::trusted_peers) and
/// [`shared_secret`](Self::shared_secret) enforce the boundary where the
/// network alone cannot; with either set, identity headers failing the check
/// are rejected (401), not ignored: a forgery attempt is loud.
///
/// A missing user header abstains; an empty or non-UTF-8 one is rejected.
pub struct Oauth2ProxyAuthenticator {
    user_headers: Vec<String>,
    groups_header: String,
    operator_group: Option<String>,
    trusted_peers: Option<Vec<Cidr>>,
    shared_secret: Option<(String, String)>,
}

impl Default for Oauth2ProxyAuthenticator {
    fn default() -> Self {
        Self {
            user_headers: vec![
                "x-forwarded-email".to_string(),
                "x-forwarded-user".to_string(),
            ],
            groups_header: "x-forwarded-groups".to_string(),
            operator_group: None,
            trusted_peers: None,
            shared_secret: None,
        }
    }
}

impl Oauth2ProxyAuthenticator {
    pub(super) fn verifies_proxy(&self) -> bool {
        self.trusted_peers.is_some() || self.shared_secret.is_some()
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the default email-then-user lookup.
    pub fn user_header(mut self, name: impl Into<String>) -> Self {
        self.user_headers = vec![name.into()];
        self
    }

    pub fn groups_header(mut self, name: impl Into<String>) -> Self {
        self.groups_header = name.into();
        self
    }

    pub fn operator_group(mut self, group: impl Into<String>) -> Self {
        self.operator_group = Some(group.into());
        self
    }

    /// Only trust identity headers from TCP peers inside these CIDRs (a bare
    /// address means that one host). The peer is the connection address:
    /// this names the proxy itself, never a client-supplied
    /// `X-Forwarded-For`. A request with no known peer fails the check.
    ///
    /// Errors on an unparsable CIDR or an empty list.
    pub fn trusted_peers<I, S>(mut self, cidrs: I) -> anyhow::Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let parsed = cidrs
            .into_iter()
            .map(|c| Cidr::parse(c.as_ref()))
            .collect::<anyhow::Result<Vec<_>>>()?;
        anyhow::ensure!(!parsed.is_empty(), "trusted_peers needs at least one CIDR");
        self.trusted_peers = Some(parsed);
        Ok(self)
    }

    /// Only trust identity headers on requests carrying `header: secret`, as
    /// injected by the proxy. Compared in constant time.
    pub fn shared_secret(mut self, header: impl Into<String>, secret: impl Into<String>) -> Self {
        self.shared_secret = Some((header.into().to_ascii_lowercase(), secret.into()));
        self
    }

    fn check_trust(&self, parts: &Parts) -> Result<(), &'static str> {
        if let Some(cidrs) = &self.trusted_peers {
            let peer = parts
                .extensions
                .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
                .map(|c| c.0.ip());
            match peer {
                Some(ip) if cidrs.iter().any(|c| c.contains(ip)) => {}
                Some(_) => return Err("identity headers from an untrusted peer"),
                None => return Err("identity headers with no known peer address"),
            }
        }
        if let Some((header, secret)) = &self.shared_secret {
            let presented = parts.headers.get(header.as_str()).map(|v| v.as_bytes());
            if !presented.is_some_and(|p| constant_time_eq(p, secret.as_bytes())) {
                return Err("identity headers without the proxy secret");
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
struct Cidr {
    net: std::net::IpAddr,
    prefix: u8,
}

impl Cidr {
    fn parse(s: &str) -> anyhow::Result<Self> {
        let (addr, prefix) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let net: std::net::IpAddr = addr
            .trim()
            .parse()
            .map_err(|e| anyhow::anyhow!("bad CIDR '{s}': {e}"))?;
        let max = if net.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| anyhow::anyhow!("bad CIDR '{s}': prefix must be 0..={max}"))?,
            None => max,
        };
        Ok(Self { net, prefix })
    }

    fn contains(&self, ip: std::net::IpAddr) -> bool {
        use std::net::IpAddr;
        // An IPv4 peer on a dual-stack socket arrives as ::ffff:a.b.c.d.
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            v4 => v4,
        };
        let (net, ip, bits) = match (self.net, ip) {
            (IpAddr::V4(n), IpAddr::V4(i)) => (u32::from(n) as u128, u32::from(i) as u128, 32u32),
            (IpAddr::V6(n), IpAddr::V6(i)) => (u128::from(n), u128::from(i), 128u32),
            _ => return false,
        };
        let shift = bits - self.prefix as u32;
        shift >= bits || (net >> shift) == (ip >> shift)
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[async_trait::async_trait]
impl Authenticator for Oauth2ProxyAuthenticator {
    async fn authenticate(&self, parts: &Parts) -> Result<Option<Subject>, AuthError> {
        let Some((name, value)) = self
            .user_headers
            .iter()
            .find_map(|h| parts.headers.get(h.as_str()).map(|v| (h, v)))
        else {
            return Ok(None);
        };
        if let Err(reason) = self.check_trust(parts) {
            tracing::warn!(reason, "rejecting forwarded identity headers");
            return Err(AuthError::Invalid(reason.to_string()));
        }
        let id = value
            .to_str()
            .map_err(|_| AuthError::Invalid(format!("{name} is not valid UTF-8")))?
            .trim();
        if id.is_empty() {
            return Err(AuthError::Invalid(format!("{name} is empty")));
        }
        let operator = self.operator_group.as_deref().is_some_and(|op| {
            parts
                .headers
                .get(self.groups_header.as_str())
                .and_then(|v| v.to_str().ok())
                .is_some_and(|groups| groups.split(',').any(|g| g.trim() == op))
        });
        Ok(Some(Subject {
            id: SubjectId(id.to_string()),
            operator,
        }))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn parts(headers: &[(&str, &str)]) -> Parts {
        let mut req = http::Request::builder();
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        req.body(()).unwrap().into_parts().0
    }

    #[tokio::test]
    async fn oauth2_proxy_abstains_without_header() {
        let a = Oauth2ProxyAuthenticator::new();
        assert!(a.authenticate(&parts(&[])).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn oauth2_proxy_authenticates_from_email() {
        let a = Oauth2ProxyAuthenticator::new();
        let s = a
            .authenticate(&parts(&[
                ("x-forwarded-email", "ada@example.com"),
                ("x-forwarded-user", "ada"),
            ]))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(s.id, SubjectId("ada@example.com".into()));
        assert!(!s.operator);
    }

    #[tokio::test]
    async fn oauth2_proxy_falls_back_to_user_header() {
        let a = Oauth2ProxyAuthenticator::new();
        let s = a
            .authenticate(&parts(&[("x-forwarded-user", "ada")]))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(s.id, SubjectId("ada".into()));
    }

    #[tokio::test]
    async fn oauth2_proxy_rejects_empty_header() {
        let a = Oauth2ProxyAuthenticator::new();
        let r = a.authenticate(&parts(&[("x-forwarded-email", "")])).await;
        assert!(matches!(r, Err(AuthError::Invalid(_))));
    }

    #[tokio::test]
    async fn oauth2_proxy_operator_only_with_configured_group() {
        async fn op(a: &Oauth2ProxyAuthenticator, groups: &str) -> bool {
            let p = parts(&[
                ("x-forwarded-email", "ada@example.com"),
                ("x-forwarded-groups", groups),
            ]);
            a.authenticate(&p).await.unwrap().unwrap().operator
        }
        let user = ("x-forwarded-email", "ada@example.com");

        // No operator group configured: nobody is operator.
        let unset = Oauth2ProxyAuthenticator::new();
        assert!(!op(&unset, "ops").await);

        let a = Oauth2ProxyAuthenticator::new().operator_group("ops");
        assert!(op(&a, "ops").await);
        assert!(op(&a, "dev, ops ,qa").await);
        assert!(!op(&a, "dev,qa").await);
        assert!(!op(&a, "devops,ops-readonly").await);
        let no_groups = a.authenticate(&parts(&[user])).await.unwrap().unwrap();
        assert!(!no_groups.operator);

        let custom = Oauth2ProxyAuthenticator::new()
            .groups_header("x-auth-groups")
            .operator_group("ops");
        let p = parts(&[user, ("x-auth-groups", "ops")]);
        assert!(custom.authenticate(&p).await.unwrap().unwrap().operator);
    }

    pub(crate) fn from_peer(peer: &str, headers: &[(&str, &str)]) -> Parts {
        let mut p = parts(headers);
        let addr: std::net::SocketAddr = peer.parse().unwrap();
        p.extensions.insert(axum::extract::ConnectInfo(addr));
        p
    }

    pub(crate) const USER: (&str, &str) = ("x-forwarded-email", "ada@example.com");

    #[tokio::test]
    async fn oauth2_proxy_trusted_peers_gate_identity_headers() {
        let a = Oauth2ProxyAuthenticator::new()
            .trusted_peers(["127.0.0.1", "10.0.0.0/8", "fd00::/8"])
            .unwrap();
        for peer in [
            "127.0.0.1:1",
            "10.20.30.40:1",
            "[fd12::1]:1",
            // An IPv4 peer on a dual-stack socket.
            "[::ffff:10.0.0.9]:1",
        ] {
            let s = a.authenticate(&from_peer(peer, &[USER])).await;
            assert!(s.unwrap().is_some(), "{peer} should be trusted");
        }
        for peer in ["127.0.0.2:1", "192.168.1.1:1", "[fe80::1]:1"] {
            let r = a.authenticate(&from_peer(peer, &[USER])).await;
            assert!(
                matches!(r, Err(AuthError::Invalid(_))),
                "{peer} must be refused"
            );
        }
        // No peer known (served without connect info): fail closed.
        assert!(matches!(
            a.authenticate(&parts(&[USER])).await,
            Err(AuthError::Invalid(_))
        ));
        // No identity headers: still abstains, whatever the peer.
        assert!(a
            .authenticate(&from_peer("192.168.1.1:1", &[]))
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn oauth2_proxy_shared_secret_gates_identity_headers() {
        let a = Oauth2ProxyAuthenticator::new().shared_secret("X-Proxy-Secret", "s3cret");
        let ok = parts(&[USER, ("x-proxy-secret", "s3cret")]);
        assert!(a.authenticate(&ok).await.unwrap().is_some());
        for bad in [
            parts(&[USER]),
            parts(&[USER, ("x-proxy-secret", "s3cre")]),
            parts(&[USER, ("x-proxy-secret", "s3cret!")]),
        ] {
            assert!(matches!(
                a.authenticate(&bad).await,
                Err(AuthError::Invalid(_))
            ));
        }
        assert!(a.authenticate(&parts(&[])).await.unwrap().is_none());
    }

    #[test]
    fn cidr_parsing() {
        assert!(Cidr::parse("0.0.0.0/0")
            .unwrap()
            .contains("8.8.8.8".parse().unwrap()));
        assert!(Cidr::parse("::/0")
            .unwrap()
            .contains("::1".parse().unwrap()));
        assert!(!Cidr::parse("10.0.0.0/8")
            .unwrap()
            .contains("::1".parse().unwrap()));
        for bad in ["10.0.0.0/33", "::/129", "10.0.0/8", "nope", "10.0.0.0/x"] {
            assert!(Cidr::parse(bad).is_err(), "{bad}");
        }
        assert!(Oauth2ProxyAuthenticator::new()
            .trusted_peers(Vec::<&str>::new())
            .is_err());
    }
}
