use super::*;
use crate::tenancy::auth::tests::{from_peer, parts, USER};
use crate::SingleTenant;
use http::request::Parts;

fn resolve(
    explicit: Vec<Box<dyn Authenticator>>,
    vars: &[(&str, &str)],
    release: bool,
) -> anyhow::Result<AuthChain> {
    let vars: Vec<(String, String)> = vars
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    resolve_chain(
        explicit,
        OperatorPolicy::default(),
        move |k| vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()),
        release,
    )
}

async fn subject(chain: &AuthChain, p: &Parts) -> Result<Option<Subject>, ()> {
    let mut s = chain.authenticators[0]
        .authenticate(p)
        .await
        .map_err(|_| ())?;
    if let Some(s) = s.as_mut() {
        chain
            .operators
            .apply(s, p.extensions.get::<Listener>().copied());
    }
    Ok(s)
}

async fn who(chain: &AuthChain, p: &Parts) -> Result<Option<String>, ()> {
    Ok(subject(chain, p).await?.map(|s| s.id.0))
}

#[tokio::test]
async fn unset_auth_is_dev_in_debug_and_proxy_in_release() {
    let debug = resolve(vec![], &[], false).unwrap();
    assert_eq!(who(&debug, &parts(&[])).await, Ok(Some("dev".into())));

    let release = resolve(vec![], &[], true).unwrap();
    assert_eq!(who(&release, &parts(&[])).await, Ok(None));
    assert_eq!(
        who(&release, &parts(&[USER])).await,
        Ok(Some("ada@example.com".into()))
    );
    // Blank counts as unset.
    let blank = resolve(vec![], &[("OMALE_AUTH", " ")], true).unwrap();
    assert_eq!(who(&blank, &parts(&[])).await, Ok(None));
}

#[tokio::test]
async fn dev_is_refused_in_release() {
    let err = resolve(vec![], &[("OMALE_AUTH", "dev")], true)
        .err()
        .expect("must fail boot");
    assert!(
        err.to_string().contains("refused in a release build"),
        "{err}"
    );
}

#[tokio::test]
async fn proxy_mode_reads_its_knobs() {
    let chain = resolve(
        vec![],
        &[
            ("OMALE_AUTH", "proxy"),
            ("OMALE_AUTH_TRUSTED_PEERS", "10.0.0.0/8, 127.0.0.1"),
            ("OMALE_AUTH_PROXY_SECRET", "s3cret"),
            ("OMALE_AUTH_OPERATOR_GROUP", "ops"),
            ("OMALE_AUTH_USER_HEADER", "X-Auth-User"),
        ],
        false,
    )
    .unwrap();
    let ok = from_peer(
        "10.1.1.1:1",
        &[
            ("x-auth-user", "ada"),
            ("x-forwarded-groups", "ops"),
            (DEFAULT_SECRET_HEADER, "s3cret"),
        ],
    );
    let s = subject(&chain, &ok).await.unwrap().unwrap();
    assert_eq!(s.id.0, "ada");
    assert!(s.operator);
    let bad_peer = from_peer(
        "192.168.0.1:1",
        &[("x-auth-user", "ada"), (DEFAULT_SECRET_HEADER, "s3cret")],
    );
    assert_eq!(who(&chain, &bad_peer).await, Err(()));
    let no_secret = from_peer("10.1.1.1:1", &[("x-auth-user", "ada")]);
    assert_eq!(who(&chain, &no_secret).await, Err(()));
}

#[tokio::test]
async fn misconfiguration_fails_boot() {
    for (vars, release, needle) in [
        (
            vec![("OMALE_AUTH", "oidc")],
            false,
            "expected 'dev' or 'proxy'",
        ),
        (
            vec![("OMALE_AUTH_OPERATOR_GROUP", "ops")],
            false,
            "auth resolved to dev",
        ),
        (
            vec![("OMALE_AUTH_TRUSTED_PEERS", "10.0.0.0/33")],
            true,
            "OMALE_AUTH_TRUSTED_PEERS",
        ),
        (
            vec![("OMALE_AUTH_PROXY_SECRET_HEADER", "x-s")],
            true,
            "without OMALE_AUTH_PROXY_SECRET",
        ),
    ] {
        let err = resolve(vec![], &vars, release)
            .err()
            .expect("must fail boot")
            .to_string();
        assert!(err.contains(needle), "{vars:?}: {err}");
    }
}

#[tokio::test]
async fn an_explicit_chain_wins_and_rejects_auth_env() {
    let chain = resolve(vec![Box::new(SingleTenant::default())], &[], true).unwrap();
    assert_eq!(who(&chain, &parts(&[])).await, Ok(Some("local".into())));

    let err = resolve(
        vec![Box::new(SingleTenant::default())],
        &[("OMALE_AUTH", "proxy")],
        true,
    )
    .err()
    .expect("must fail boot");
    assert!(err.to_string().contains("fixed by the binary"), "{err}");
}

fn on_listener(l: Listener, headers: &[(&str, &str)]) -> Parts {
    let mut p = parts(headers);
    p.extensions.insert(l);
    p
}

async fn is_operator(chain: &AuthChain, p: &Parts) -> Option<bool> {
    subject(chain, p).await.unwrap().map(|s| s.operator)
}

#[tokio::test]
async fn allowlisted_operators_from_env_in_either_mode() {
    for (mode, user) in [
        ("proxy", ("x-forwarded-email", "ada@example.com")),
        ("dev", ("x-debug-subject", "ada@example.com")),
    ] {
        let chain = resolve(
            vec![],
            &[
                ("OMALE_AUTH", mode),
                ("OMALE_AUTH_OPERATORS", "root@x, ada@example.com"),
            ],
            false,
        )
        .unwrap();
        let p = on_listener(Listener::App, &[user]);
        assert_eq!(is_operator(&chain, &p).await, Some(true), "{mode}");
        let other = on_listener(Listener::App, &[(user.0, "bob@example.com")]);
        assert_eq!(is_operator(&chain, &other).await, Some(false), "{mode}");
    }
}

#[tokio::test]
async fn operator_by_listener_promotes_only_there_and_only_the_authenticated() {
    let chain = resolve(
        vec![],
        &[
            ("OMALE_AUTH", "proxy"),
            ("OMALE_AUTH_OPERATOR_BY_LISTENER", "true"),
        ],
        true,
    )
    .unwrap();
    let op = on_listener(Listener::Operator, &[USER]);
    assert_eq!(is_operator(&chain, &op).await, Some(true));
    let app = on_listener(Listener::App, &[USER]);
    assert_eq!(is_operator(&chain, &app).await, Some(false));
    // No identity: nothing to promote — still anonymous.
    let anon = on_listener(Listener::Operator, &[]);
    assert_eq!(is_operator(&chain, &anon).await, None);

    let err = resolve(vec![], &[("OMALE_AUTH_OPERATOR_BY_LISTENER", "yes")], true)
        .err()
        .expect("must fail boot");
    assert!(err.to_string().contains("expected true or false"), "{err}");
}

#[tokio::test]
async fn the_policy_never_demotes() {
    let chain = resolve(vec![], &[("OMALE_AUTH", "proxy")], false).unwrap();
    // Chain resolved without policy; an authenticator's own marking stays.
    let dev = resolve(vec![], &[], false).unwrap();
    let p = on_listener(Listener::App, &[("x-debug-operator", "true")]);
    assert_eq!(is_operator(&dev, &p).await, Some(true));
    assert!(chain.operators.ids.is_empty() && !chain.operators.by_listener);
}

#[test]
fn operator_org_from_env_and_its_conflicts() {
    // Mode-independent: valid under dev, not a "proxy knob".
    let chain = resolve(vec![], &[("OMALE_AUTH_OPERATOR_ORG", " staff ")], false).unwrap();
    assert_eq!(chain.operators.org.as_deref(), Some("staff"));

    let built = OperatorPolicy {
        org: Some("staff".into()),
        ..Default::default()
    };
    let env = |k: &str| (k == "OMALE_AUTH_OPERATOR_ORG").then(|| "ops".to_string());
    let err = resolve_chain(vec![], built.clone(), env, false)
        .err()
        .expect("must fail boot");
    assert!(err.to_string().contains("contradicts"), "{err}");
    let same = |k: &str| (k == "OMALE_AUTH_OPERATOR_ORG").then(|| "staff".to_string());
    assert!(resolve_chain(vec![], built, same, false).is_ok());
}
