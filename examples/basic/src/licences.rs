//! Where `reports.premium` comes from. Entitlements arrive as `Grant`
//! records, believed only from modules the host declares as authorities:
//! a feature module can never unlock itself. A real product grants from a
//! billing flow or a licence import; this one has an operator command:
//!
//! ```sh
//! omale-example-basic op licences grant org=acme
//! ```

use omale::{contract, enqueue, Grant, GrantSubject, Module, Op, OrgId, Produces};

use crate::REPORTS_FEATURE;

pub struct Licences;

impl Produces<Grant> for Licences {}

#[async_trait::async_trait]
impl Module for Licences {
    type Config = ();
    fn name(&self) -> &'static str {
        "licences"
    }

    contract! {
        produces: [Grant],
    }

    // The op only writes the outbox: the serving process relays the grant,
    // and the op runs safely next to a live instance.
    fn ops(&self) -> Vec<Op<Self>> {
        vec![Op::new(
            "grant",
            "Grant reports.premium to an org (org=<id>)",
            |mc, _ctx, args| async move {
                let org = args.require("org")?.to_string();
                let mut tx = mc.tx().await?;
                enqueue(
                    &mut tx,
                    &Grant {
                        subject: GrantSubject::Org(OrgId(org)),
                        features: [REPORTS_FEATURE.to_string()].into(),
                        limits: Default::default(),
                        valid_until: None,
                        source: "licences".into(),
                    },
                )
                .await?;
                tx.commit().await
            },
        )]
    }
}
