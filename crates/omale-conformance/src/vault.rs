//! A second module with an org-keyed table, for isolation / RLS tests.

use omale::{contract, enqueue, Ack, Consumes, Event, Module, ModuleCtx, ModuleTx, Produces};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Default)]
pub struct Vault;

impl Vault {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SecretNoted {
    pub org: String,
    pub value: String,
}

impl Event for SecretNoted {
    const SUBJECT: &'static str = "conformance.secret.noted";
}

impl Produces<SecretNoted> for Vault {}

#[async_trait::async_trait]
impl Consumes<SecretNoted> for Vault {
    async fn handle(&self, ev: SecretNoted, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        // Deliberately no org check: the envelope-org binding plus RLS on
        // `secrets` are the guarantee under test: a mismatched or
        // unstamped event must be refused by the database, not by us.
        sqlx::query("INSERT INTO secrets (org_id, value) VALUES ($1, $2)")
            .bind(&ev.org)
            .bind(&ev.value)
            .execute(tx.conn())
            .await?;
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Module for Vault {
    type Config = ();
    fn name(&self) -> &'static str {
        "vault"
    }

    fn migrator(&self) -> Option<sqlx::migrate::Migrator> {
        Some(sqlx::migrate!("./migrations_vault"))
    }

    fn org_tables(&self) -> &'static [&'static str] {
        &["secrets"]
    }

    contract! {
        produces: [SecretNoted],
        consumes: [SecretNoted],
    }
}

/// `tx_for_org` stamps the envelope with the org, and the delivery runs
/// bound to it.
pub async fn note_secret(mc: &ModuleCtx<Vault>, org: &str, value: &str) -> anyhow::Result<()> {
    let mut tx = mc.tx_for_org(&omale::OrgId(org.to_string())).await?;
    enqueue(
        &mut tx,
        &SecretNoted {
            org: org.to_string(),
            value: value.to_string(),
        },
    )
    .await?;
    tx.commit().await
}
