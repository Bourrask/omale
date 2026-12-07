//! Per-module roles and row-level security, defended as security claims
//! rather than happy-path filtering.

use omale::{DevAuthenticator, Host, Open, OrgId};
use omale_conformance::{note_secret, Mode, Pinger, SecretNoted, Vault};

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Pinger::new(Mode::Count))
        .module(Vault::new())
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

#[tokio::test]
async fn a_module_role_cannot_read_another_modules_schema() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;

    // The database itself must refuse pinger's role on vault's schema.
    app.as_module_org(
        "vault",
        "acme",
        "INSERT INTO secrets (org_id, value) VALUES ('acme','s3cret')",
    )
    .await?;

    let err = app
        .as_module("pinger", "SELECT value FROM m_vault.secrets")
        .await
        .expect_err("cross-schema read must be denied by the database");
    let msg = err.to_string();
    assert!(
        msg.contains("permission denied") || msg.contains("does not exist"),
        "expected a permission/visibility error, got: {msg}"
    );
    Ok(())
}

#[tokio::test]
async fn rls_rejects_a_cross_org_write() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;

    // The write side of RLS, which happy-path tests never hit.
    let err = app
        .as_module_org(
            "vault",
            "acme",
            "INSERT INTO secrets (org_id, value) VALUES ('globex','leak')",
        )
        .await
        .expect_err("cross-org write must be refused by RLS");
    assert!(
        err.to_string().contains("row-level security"),
        "expected RLS violation, got: {err}"
    );

    // Proves the policy is not just blocking everything.
    let n = app
        .as_module_org(
            "vault",
            "acme",
            "INSERT INTO secrets (org_id, value) VALUES ('acme','ok')",
        )
        .await?;
    assert_eq!(n, 1);
    Ok(())
}

#[tokio::test]
async fn rls_filters_reads_across_orgs() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    app.as_module_org(
        "vault",
        "acme",
        "INSERT INTO secrets (org_id, value) VALUES ('acme','a')",
    )
    .await?;
    app.as_module_org(
        "vault",
        "globex",
        "INSERT INTO secrets (org_id, value) VALUES ('globex','g')",
    )
    .await?;

    let n = app
        .as_module_org("vault", "acme", "UPDATE secrets SET value = value")
        .await?;
    assert_eq!(n, 1, "bound to acme, only acme's row is visible");
    Ok(())
}

#[tokio::test]
async fn unbound_access_to_an_org_table_raises() -> anyhow::Result<()> {
    // Unbound access must raise: an empty result would let a consumer that
    // forgot its binding commit nothing and ack.
    let app = omale::testing::spawn(host()).await?;
    app.as_module_org(
        "vault",
        "acme",
        "INSERT INTO secrets (org_id, value) VALUES ('acme','a')",
    )
    .await?;
    app.as_module_org(
        "vault",
        "globex",
        "INSERT INTO secrets (org_id, value) VALUES ('globex','g')",
    )
    .await?;

    let err = app
        .as_module("vault", "UPDATE secrets SET value = value")
        .await
        .expect_err("unbound access to an org table must raise");
    assert!(
        err.to_string().contains("unbound transaction"),
        "expected the unbound-transaction error, got: {err}"
    );
    Ok(())
}

#[tokio::test]
async fn tx_for_org_filters_and_tx_cross_org_spans() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    app.as_module_org(
        "vault",
        "acme",
        "INSERT INTO secrets (org_id, value) VALUES ('acme','a')",
    )
    .await?;
    app.as_module_org(
        "vault",
        "globex",
        "INSERT INTO secrets (org_id, value) VALUES ('globex','g')",
    )
    .await?;
    let mc = app.module_ctx::<Vault>("vault");

    let mut tx = mc.tx_for_org(&OrgId("acme".into())).await?;
    let n = sqlx::query("UPDATE secrets SET value = value")
        .execute(tx.conn())
        .await?
        .rows_affected();
    tx.commit().await?;
    assert_eq!(n, 1, "tx_for_org sees only the bound org");

    let mut tx = mc.tx_cross_org().await?;
    let n = sqlx::query("UPDATE secrets SET value = value")
        .execute(tx.conn())
        .await?
        .rows_affected();
    tx.commit().await?;
    assert_eq!(n, 2, "tx_cross_org deliberately spans every org");
    Ok(())
}

#[tokio::test]
async fn a_delivery_runs_under_the_producers_org_scope() -> anyhow::Result<()> {
    // The envelope carries the producer's org to the consumer: the
    // insert passes RLS with no org filtering in the handler.
    let app = omale::testing::spawn(host()).await?;
    let mc = app.module_ctx::<Vault>("vault");
    note_secret(&mc, "acme", "s3cret").await?;
    app.drain().await?;

    let n = app
        .as_module_org("vault", "acme", "UPDATE secrets SET value = value")
        .await?;
    assert_eq!(n, 1, "the consumer's write landed under the producer's org");
    assert!(app.dead_letters().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_cross_org_payload_is_refused_by_the_database() -> anyhow::Result<()> {
    // A payload naming another org than its envelope must dead-letter, not
    // land in the wrong org.
    let app = omale::testing::spawn(host()).await?;
    app.deliver_org(
        "vault",
        Some("acme"),
        &SecretNoted {
            org: "globex".into(),
            value: "leak".into(),
        },
    )
    .await?;

    let dlq = app.dead_letters().await?;
    assert_eq!(dlq.len(), 1, "the cross-org write must dead-letter");
    assert!(
        dlq[0].error.contains("row-level security"),
        "expected an RLS refusal, got: {}",
        dlq[0].error
    );
    let n = app
        .as_module_org("vault", "globex", "UPDATE secrets SET value = value")
        .await?;
    assert_eq!(n, 0, "nothing leaked into globex");
    Ok(())
}

#[tokio::test]
async fn an_unstamped_event_touching_an_org_table_raises() -> anyhow::Result<()> {
    // An unstamped event must dead-letter, never commit zero rows silently
    // nor pass for every org.
    let app = omale::testing::spawn(host()).await?;
    app.deliver(
        "vault",
        &SecretNoted {
            org: "acme".into(),
            value: "s".into(),
        },
    )
    .await?;

    let dlq = app.dead_letters().await?;
    assert_eq!(dlq.len(), 1, "the unbound write must dead-letter");
    assert!(
        dlq[0].error.contains("unbound transaction"),
        "expected the unbound-transaction error, got: {}",
        dlq[0].error
    );
    Ok(())
}

#[tokio::test]
async fn an_outbox_row_claiming_every_org_is_dead_lettered() -> anyhow::Result<()> {
    // Cross-org bindings come only from `tx_cross_org`, never from data: a
    // row written straight into the outbox with org `*` must not be
    // delivered bound to every org.
    let app = omale::testing::spawn(host()).await?;
    app.as_module(
        "vault",
        r#"INSERT INTO _omale_outbox (subject, payload, org)
           VALUES ('conformance.secret.noted', '{"org":"globex","value":"forged"}', '*')"#,
    )
    .await?;
    app.drain().await?;

    let dlq = app.dead_letters().await?;
    assert_eq!(dlq.len(), 1, "{dlq:?}");
    assert_eq!(dlq[0].module, "vault");
    assert!(dlq[0].error.contains("\"*\""), "{}", dlq[0].error);
    let mut tx = app.module_ctx::<Vault>("vault").tx_cross_org().await?;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM secrets")
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    assert_eq!(n, 0, "the consumer ran under the forged binding");
    Ok(())
}
