//! One relay per module across all instances, which preserves outbox order:
//! a lease row whose epoch bumps on every take fences out a stale holder.

use sqlx::PgPool;

/// Standbys poll at `renew_every` too: a dead leader is replaced within
/// about one `ttl`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LeaseTiming {
    pub(crate) ttl: std::time::Duration,
    pub(crate) renew_every: std::time::Duration,
}

impl LeaseTiming {
    pub(crate) const SERVE: Self = Self::from_ttl(std::time::Duration::from_secs(30));

    /// Three renewals per lease: one slow round trip never lets a live
    /// leader's lease lapse.
    pub(crate) const fn from_ttl(ttl: std::time::Duration) -> Self {
        Self {
            ttl,
            renew_every: match ttl.checked_div(3) {
                Some(d) => d,
                None => ttl,
            },
        }
    }
}

/// Another instance took the lease over; the tick published nothing.
#[derive(Debug)]
pub(crate) struct LeaseLost(pub(crate) &'static str);

impl std::fmt::Display for LeaseLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "relay lease lost for {}", self.0)
    }
}

impl std::error::Error for LeaseLost {}

/// `None` while another instance holds a live lease. Two instances racing for
/// one expired lease serialize on the row lock, and the loser re-evaluates
/// the condition against the winner's row.
pub(crate) async fn try_acquire_lease(
    host_pool: &PgPool,
    module: &str,
    holder: &str,
    ttl: std::time::Duration,
) -> anyhow::Result<Option<i64>> {
    let epoch: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO omale.relay_lease (module, epoch, holder, expires_at) \
         VALUES ($1, 1, $2, now() + make_interval(secs => $3)) \
         ON CONFLICT (module) DO UPDATE \
           SET epoch = omale.relay_lease.epoch + 1, holder = $2, \
               expires_at = now() + make_interval(secs => $3) \
           WHERE omale.relay_lease.expires_at IS NULL \
              OR omale.relay_lease.expires_at <= now() \
              OR omale.relay_lease.holder = $2 \
         RETURNING epoch",
    )
    .bind(module)
    .bind(holder)
    .bind(ttl.as_secs_f64())
    .fetch_optional(host_pool)
    .await?;
    Ok(epoch.map(|(e,)| e))
}

/// For the test host: unconditional (the newest boot drives, epochs stay
/// real for fencing tests) and left expired, because it runs no background
/// relay and must never keep a serving instance standing by.
pub(crate) async fn take_lease_unrelayed(
    host_pool: &PgPool,
    module: &str,
    holder: &str,
) -> anyhow::Result<i64> {
    let (epoch,): (i64,) = sqlx::query_as(
        "INSERT INTO omale.relay_lease (module, epoch, holder, expires_at) \
         VALUES ($1, 1, $2, now()) \
         ON CONFLICT (module) DO UPDATE \
           SET epoch = omale.relay_lease.epoch + 1, holder = $2, expires_at = now() \
         RETURNING epoch",
    )
    .bind(module)
    .bind(holder)
    .fetch_one(host_pool)
    .await?;
    Ok(epoch)
}

/// `false` once another instance took the lease over.
pub(super) async fn renew_lease(
    host_pool: &PgPool,
    module: &str,
    holder: &str,
    epoch: i64,
    ttl: std::time::Duration,
) -> anyhow::Result<bool> {
    let done = sqlx::query(
        "UPDATE omale.relay_lease SET expires_at = now() + make_interval(secs => $4) \
         WHERE module = $1 AND holder = $2 AND epoch = $3",
    )
    .bind(module)
    .bind(holder)
    .bind(epoch)
    .bind(ttl.as_secs_f64())
    .execute(host_pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// On graceful stop, letting a standby take over at its next poll instead of
/// waiting out the TTL.
pub(super) async fn release_lease(
    host_pool: &PgPool,
    module: &str,
    holder: &str,
    epoch: i64,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE omale.relay_lease SET expires_at = now() \
         WHERE module = $1 AND holder = $2 AND epoch = $3",
    )
    .bind(module)
    .bind(holder)
    .bind(epoch)
    .execute(host_pool)
    .await?;
    Ok(())
}

#[cfg_attr(not(feature = "testing"), allow(dead_code))]
pub(crate) struct RelayLease {
    pub(crate) module: &'static str,
    pub(crate) schema: String,
    pub(crate) epoch: i64,
}

#[cfg(test)]
mod tests {
    use super::LeaseTiming;
    use std::time::Duration;

    #[test]
    fn renewal_runs_three_times_per_lease() {
        let t = LeaseTiming::from_ttl(Duration::from_secs(12));
        assert_eq!(
            (t.ttl, t.renew_every),
            (Duration::from_secs(12), Duration::from_secs(4))
        );
        let serve = LeaseTiming::SERVE;
        assert_eq!(
            (serve.ttl, serve.renew_every),
            (Duration::from_secs(30), Duration::from_secs(10))
        );
    }
}
