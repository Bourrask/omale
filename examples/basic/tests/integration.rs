//! The example doubles as the framework's end-to-end fixture: tenancy
//! guard, row-level security, the outbox loop, membership provenance and
//! entitlement gating, all through one small product. Needs the test
//! Postgres on :5433.

use omale::{
    Check, CheckSubject, DevAuthenticator, Entitlement, Event, Host, Level, MembershipChanged,
    Open, OrgId, Providers, Role, SubjectId, Verdict,
};
use omale_example_basic::TaskCreated;

// The binary's own composition, with the authenticator its debug build picks
// when `OMALE_AUTH` is unset.
fn dev_host() -> Host<omale::Gated> {
    omale_example_basic::host()
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

#[tokio::test]
async fn the_quickstart_works_for_the_default_dev_subject() -> anyhow::Result<()> {
    let app = omale::testing::spawn(dev_host()).await?;
    // The directory's boot-time membership travels as an event like any other.
    app.drain().await?;

    let (status, body) = app
        .req(
            "POST",
            "/orgs/acme/tasks",
            None,
            Some(serde_json::json!({"title": "hello"})),
        )
        .await?;
    assert_eq!(
        status, 201,
        "dev is a member of acme out of the box: {body}"
    );

    let (status, body) = app.req("GET", "/orgs/acme/tasks", None, None).await?;
    assert_eq!(status, 200);
    assert_eq!(body[0]["title"], "hello", "listed: {body}");

    app.drain().await?;
    let (_, body) = app.req("GET", "/stats/orgs/acme/tasks", None, None).await?;
    assert_eq!(body["created"], 1, "the stats module reacted: {body}");

    let (status, _) = app.req("GET", "/reports", None, None).await?;
    assert_eq!(status, 403, "the gated module stays locked");
    Ok(())
}

#[test]
fn event_names_leave_the_module_prefix_to_the_host() {
    // The host publishes `<module>.<NAME>`: a name repeating the
    // module id would go out as `tasks.tasks.…`.
    assert!(
        !TaskCreated::NAME.starts_with("tasks."),
        "{}",
        TaskCreated::NAME
    );
}

#[tokio::test]
async fn org_scoped_crud_with_rls_and_outbox_loop() -> anyhow::Result<()> {
    let app = omale::testing::spawn(dev_host()).await?;
    app.seed_membership("acme", "alice", "owner").await?;
    app.seed_membership("globex", "bob", "owner").await?;

    // The guard refuses a non-member before the handler runs.
    let (status, _) = app
        .req(
            "POST",
            "/orgs/acme/tasks",
            Some("bob"),
            Some(serde_json::json!({"title": "sneak"})),
        )
        .await?;
    assert_eq!(
        status, 403,
        "non-member must be refused (guard fails closed)"
    );

    let (status, body) = app
        .req(
            "POST",
            "/orgs/acme/tasks",
            Some("alice"),
            Some(serde_json::json!({"title": "hello"})),
        )
        .await?;
    assert_eq!(status, 201, "create failed: {body}");
    let (status, _) = app
        .req(
            "POST",
            "/orgs/globex/tasks",
            Some("bob"),
            Some(serde_json::json!({"title": "world"})),
        )
        .await?;
    assert_eq!(status, 201);

    // Committed with the insert, not yet delivered: the relay has not run.
    let staged = app.staged::<TaskCreated>().await?;
    assert_eq!(staged.len(), 2, "two TaskCreated staged");

    // The list handler has no WHERE clause; row-level security filters.
    let (status, body) = app
        .req("GET", "/orgs/acme/tasks", Some("alice"), None)
        .await?;
    assert_eq!(status, 200);
    let rows = body.as_array().unwrap();
    assert_eq!(
        rows.len(),
        1,
        "alice must see only acme's task, saw: {body}"
    );
    assert_eq!(rows[0]["title"], "hello");

    // Tests drive delivery by hand: assertions stay deterministic.
    app.drain().await?;
    assert!(
        app.staged::<TaskCreated>().await?.is_empty(),
        "outbox drained"
    );
    let (status, body) = app
        .req("GET", "/stats/orgs/acme/tasks", Some("alice"), None)
        .await?;
    assert_eq!(status, 200);
    assert_eq!(body["created"], 1, "acme's consumer-built stat: {body}");
    let (_, body) = app
        .req("GET", "/stats/orgs/globex/tasks", Some("bob"), None)
        .await?;
    assert_eq!(body["created"], 1, "globex's stat: {body}");

    Ok(())
}

#[tokio::test]
async fn membership_fold_feeds_the_guard_with_provenance() -> anyhow::Result<()> {
    // Membership is host-internal state with one reader, the tenancy guard,
    // which is where its provenance check is observable.
    let app = omale::testing::spawn(dev_host()).await?;

    // Only the declared directory may grant membership.
    app.deliver(
        "members",
        &MembershipChanged {
            subject: SubjectId("carol".into()),
            org: OrgId("acme".into()),
            role: Some(Role("member".into())),
        },
    )
    .await?;
    let (status, _) = app
        .req("GET", "/orgs/acme/tasks", Some("carol"), None)
        .await?;
    assert_eq!(status, 200, "the folded membership admits carol");

    app.deliver(
        "rogue-module",
        &MembershipChanged {
            subject: SubjectId("mallory".into()),
            org: OrgId("acme".into()),
            role: Some(Role("owner".into())),
        },
    )
    .await?;
    let (status, _) = app
        .req("GET", "/orgs/acme/tasks", Some("mallory"), None)
        .await?;
    assert_eq!(status, 403, "a rogue membership must not admit anyone");

    // A revocation (role: None) wins over the earlier grant.
    app.deliver(
        "members",
        &MembershipChanged {
            subject: SubjectId("carol".into()),
            org: OrgId("acme".into()),
            role: None,
        },
    )
    .await?;
    let (status, _) = app
        .req("GET", "/orgs/acme/tasks", Some("carol"), None)
        .await?;
    assert_eq!(status, 403, "revoked member refused");

    Ok(())
}

#[tokio::test]
async fn gating_never_accidentally_free_and_operator_override() -> anyhow::Result<()> {
    let app = omale::testing::spawn(dev_host()).await?;

    // Under `Open` every provider abstains, and Reports chose
    // `when_unclaimed(None)`: abstention means no access.
    let (status, _) = app.req("GET", "/reports", Some("alice"), None).await?;
    assert_eq!(status, 403, "a gated module must not be open by accident");

    // The operator bypass lives in the host; modules carry no bypass code.
    let (status, _) = app
        .req_headers(
            "GET",
            "/reports",
            &[("x-debug-subject", "root"), ("x-debug-operator", "true")],
            None,
        )
        .await?;
    assert_eq!(status, 200, "operator reaches the gated module");

    Ok(())
}

#[tokio::test]
async fn cap_bounds_grants_in_the_combiner() {
    // A cap from one provider (e.g. an expired licence) must bound another
    // provider's full grant, or most-permissive-wins would erase ceilings.
    struct Lic;
    #[async_trait::async_trait]
    impl Entitlement for Lic {
        async fn check(&self, _req: &Check) -> Verdict {
            Verdict::Cap(Level::ReadOnly)
        }
    }
    struct Sub;
    #[async_trait::async_trait]
    impl Entitlement for Sub {
        async fn check(&self, _req: &Check) -> Verdict {
            Verdict::Allow(Level::Full)
        }
    }
    let chain = Providers::new().push(Lic).push(Sub);
    let check = Check {
        subject: CheckSubject::Deployment,
        feature: "any.feature".into(),
    };
    match chain.check(&check).await {
        Verdict::Allow(Level::ReadOnly) => {}
        other => panic!("expected Allow(ReadOnly), got {other:?}"),
    }
}

#[tokio::test]
async fn required_consumer_without_producer_refuses_to_build() {
    // A required consumer whose producer is not composed in the host is
    // a refused build, not a silent no-op.
    use omale::{contract, Ack, Consumes, Module, ModuleTx};

    #[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    struct Phantom {
        x: i32,
    }
    impl omale::Event for Phantom {
        const NAME: &'static str = "phantom.event";
    }
    struct Orphan;
    #[async_trait::async_trait]
    impl Consumes<Phantom> for Orphan {
        async fn handle(&self, _ev: Phantom, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
            Ok(Ack::Done)
        }
    }
    #[async_trait::async_trait]
    impl Module for Orphan {
        type Config = ();
        fn name(&self) -> &'static str {
            "orphan"
        }
        contract! {
            consumes: [Phantom],
        }
    }

    let host = Host::new()
        .module(Orphan)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open);
    let err = match omale::testing::spawn(host).await {
        Ok(_) => panic!("must refuse to start"),
        Err(e) => e,
    };
    assert_eq!(
        err.to_string(),
        "module 'orphan' consumes 'phantom.event', but no module composed in this host \
         produces it: add the producing module (.module(...)), declare it external \
         (.external(...)), or mark the edge optional in contract! (consumes: [optional Phantom])"
    );
}

#[tokio::test]
async fn the_licences_op_opens_the_gated_routes_to_the_orgs_members() -> anyhow::Result<()> {
    let app = omale::testing::spawn(dev_host()).await?;
    app.seed_membership("acme", "alice", "member").await?;
    app.seed_membership("globex", "bob", "member").await?;
    let (status, _) = app.req("GET", "/reports", Some("alice"), None).await?;
    assert_eq!(status, 403, "not granted yet");
    let (status, _) = app
        .req("GET", "/orgs/acme/tasks/report", Some("alice"), None)
        .await?;
    assert_eq!(status, 403, "the tasks report shares the gate");
    let (status, _) = app
        .req("GET", "/orgs/acme/tasks", Some("alice"), None)
        .await?;
    assert_eq!(status, 200, "the task list stays free");

    // What `omale-example-basic op licences grant org=acme` runs: the grant
    // goes out through the outbox and lands once relayed.
    app.run_op(
        "licences",
        "grant",
        omale::OpArgs::parse(&["org=acme".to_string()]),
    )
    .await?;
    app.drain().await?;

    let (status, _) = app.req("GET", "/reports", Some("alice"), None).await?;
    assert_eq!(status, 200, "acme's grant reaches its member");
    let (status, body) = app
        .req("GET", "/orgs/acme/tasks/report", Some("alice"), None)
        .await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["total"], 0);
    let (status, _) = app.req("GET", "/reports", Some("bob"), None).await?;
    assert_eq!(status, 403, "bob belongs to no granted org");
    let (status, _) = app
        .req("GET", "/orgs/globex/tasks/report", Some("bob"), None)
        .await?;
    assert_eq!(status, 403, "globex has no grant");
    Ok(())
}
