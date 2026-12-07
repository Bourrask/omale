use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use super::{OrgId, Role, SubjectId};
use crate::events::{DeliverFn, Delivery, Envelope, Event, Trust};
use crate::module::ModuleId;

/// Believed only from the product's declared directory; the host folds it
/// into the membership table behind the tenancy guard. `role: None` revokes,
/// and the tombstone wins reads.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MembershipChanged {
    pub subject: SubjectId,
    pub org: OrgId,
    pub role: Option<Role>,
}

impl Event for MembershipChanged {
    const NAME: &'static str = "omale.membership.changed";
    const TRUST: Trust = Trust::Directory;
}

/// Idempotent and inbox-less: every instance of a split deployment runs it
/// and converges its own database's copy. Modules never read this table;
/// they keep their own replicas.
pub(crate) fn membership_fold(pool: PgPool, directory: Option<ModuleId>) -> DeliverFn {
    Arc::new(move |env: Envelope, payload: serde_json::Value| {
        let pool = pool.clone();
        Box::pin(async move {
            if Some(env.source.as_str()) != directory {
                return Ok(Delivery::Rejected("not the declared directory"));
            }
            let ev: MembershipChanged = serde_json::from_value(payload)?;
            if !super::valid_org_id(&ev.org.0) {
                return Ok(Delivery::Rejected("invalid org id"));
            }
            match &ev.role {
                Some(role) => {
                    sqlx::query(
                        "INSERT INTO omale.membership (org, subject, role, revoked) \
                         VALUES ($1, $2, $3, false) \
                         ON CONFLICT (org, subject) DO UPDATE \
                           SET role = $3, revoked = false, updated_at = now()",
                    )
                    .bind(&ev.org.0)
                    .bind(&ev.subject.0)
                    .bind(&role.0)
                    .execute(&pool)
                    .await?;
                }
                None => {
                    sqlx::query(
                        "INSERT INTO omale.membership (org, subject, role, revoked) \
                         VALUES ($1, $2, NULL, true) \
                         ON CONFLICT (org, subject) DO UPDATE \
                           SET revoked = true, updated_at = now()",
                    )
                    .bind(&ev.org.0)
                    .bind(&ev.subject.0)
                    .execute(&pool)
                    .await?;
                }
            }
            Ok(Delivery::Done)
        })
    })
}
