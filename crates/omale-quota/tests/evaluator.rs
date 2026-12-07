//! Needs the test Postgres on :5433.

use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use omale::{Module, TenantId, Window};
use omale_quota::{
    evaluate, waive, Decision, GracePolicy, Measurement, QuotaStore, Reconciler, Waiver,
};
use time::{Duration, OffsetDateTime};

struct Ingest;
#[async_trait]
impl Module for Ingest {
    type Config = ();
    fn name(&self) -> &'static str {
        "ingest"
    }
}

#[derive(Default)]
struct Recorder {
    confirms: AtomicUsize,
    forfeits: AtomicUsize,
}
#[async_trait]
impl Reconciler for Recorder {
    async fn confirm(&self, _t: &TenantId, _r: &str, _w: Window) -> anyhow::Result<()> {
        self.confirms.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn forfeit(&self, _t: &TenantId, _r: &str, _w: Window) -> anyhow::Result<()> {
        self.forfeits.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn window() -> Window {
    Window {
        from: OffsetDateTime::UNIX_EPOCH,
        to: OffsetDateTime::UNIX_EPOCH + Duration::days(1),
    }
}

async fn store() -> (omale::testing::TestApp, QuotaStore) {
    let app = omale::testing::spawn(
        omale::Host::new()
            .module(Ingest)
            .authenticator(omale::DevAuthenticator::default())
            .entitlement(omale::Open),
    )
    .await
    .unwrap();
    let mc = app.module_ctx::<Ingest>("ingest");
    let qs = QuotaStore::new(
        mc.pool().clone(),
        format!("\"{}\".quota_state", mc.schema()),
    );
    qs.provision().await.unwrap();
    (app, qs)
}

fn m<'a>(
    tenant: &'a TenantId,
    resource: &'a str,
    usage: i64,
    limit: Option<i64>,
    now: OffsetDateTime,
) -> Measurement<'a> {
    Measurement {
        tenant,
        resource,
        usage,
        limit,
        window: window(),
        now,
    }
}

#[tokio::test]
async fn full_escrow_lifecycle_through_the_store() -> anyhow::Result<()> {
    let (_app, qs) = store().await;
    let rec = Recorder::default();
    let tenant = TenantId("acme".into());
    let res = "records";
    let policy = GracePolicy {
        duration: Duration::seconds(100),
    };
    let base = OffsetDateTime::UNIX_EPOCH;

    let d = evaluate(&qs, &rec, &m(&tenant, res, 5, Some(10), base), &policy).await?;
    assert_eq!(d, Decision::Allow);
    assert_eq!(qs.gate(&tenant, res).await?, Decision::Allow);

    let d = evaluate(&qs, &rec, &m(&tenant, res, 11, Some(10), base), &policy).await?;
    assert!(matches!(d, Decision::Provisional { .. }));
    assert_eq!(rec.forfeits.load(Ordering::SeqCst), 0);

    let after = base + Duration::seconds(200);
    let d = evaluate(&qs, &rec, &m(&tenant, res, 11, Some(10), after), &policy).await?;
    assert_eq!(d, Decision::Deny);
    assert_eq!(rec.forfeits.load(Ordering::SeqCst), 1);
    assert_eq!(qs.gate(&tenant, res).await?, Decision::Deny);

    let d = evaluate(&qs, &rec, &m(&tenant, res, 3, Some(10), after), &policy).await?;
    assert_eq!(d, Decision::Allow);

    Ok(())
}

#[tokio::test]
async fn operator_waive_clears_grace() -> anyhow::Result<()> {
    let (_app, qs) = store().await;
    let rec = Recorder::default();
    let tenant = TenantId("globex".into());
    let res = "seats";
    let policy = GracePolicy {
        duration: Duration::seconds(100),
    };

    evaluate(
        &qs,
        &rec,
        &m(&tenant, res, 11, Some(10), OffsetDateTime::UNIX_EPOCH),
        &policy,
    )
    .await?;
    assert!(matches!(
        qs.gate(&tenant, res).await?,
        Decision::Provisional { .. }
    ));

    let d = waive(
        &qs,
        &rec,
        &Waiver {
            tenant: &tenant,
            resource: res,
            window: window(),
        },
        &policy,
    )
    .await?;
    assert_eq!(
        d,
        Decision::Allow,
        "operator bless clears grace while breaching"
    );
    assert_eq!(rec.confirms.load(Ordering::SeqCst), 1);
    Ok(())
}
