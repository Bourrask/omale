//! Running schedules: claiming a slot once across replicas, firing it under
//! a heartbeat, pruning old claims, and the serve-mode loops.

use crate::schedule::Future;
use crate::schedule::Timing;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use sqlx::PgPool;

use super::{Resolved, HEARTBEAT, MAX_SLEEP, RETAIN, RETAIN_ROWS, STALE_AFTER};
use crate::host::AppCtx;

fn to_offset(t: DateTime<Utc>) -> time::OffsetDateTime {
    time::OffsetDateTime::from_unix_timestamp(t.timestamp())
        .expect("a slot is a representable instant")
}

fn secs(d: Duration) -> f64 {
    d.as_secs_f64()
}

/// Claim `slot`; `true` if this caller won it: a fresh claim, or the
/// takeover of an abandoned one (unfinished, heartbeat older than
/// [`STALE_AFTER`]). The row lock of `ON CONFLICT DO UPDATE` makes a
/// takeover race single-winner: the loser re-checks a fresh heartbeat.
async fn claim(
    pool: &PgPool,
    s: &Resolved,
    slot: DateTime<Utc>,
    holder: &str,
) -> anyhow::Result<bool> {
    let res = sqlx::query(
        "INSERT INTO omale.schedule_runs (module, schedule, slot, holder, heartbeat_at) \
         VALUES ($1, $2, $3, $4, now()) \
         ON CONFLICT (module, schedule, slot) DO UPDATE \
           SET holder = EXCLUDED.holder, claimed_at = now(), heartbeat_at = now(), \
               error = NULL \
           WHERE omale.schedule_runs.finished_at IS NULL \
             AND COALESCE(omale.schedule_runs.heartbeat_at, omale.schedule_runs.claimed_at) \
                 < now() - make_interval(secs => $5)",
    )
    .bind(s.module)
    .bind(s.name)
    .bind(to_offset(slot))
    .bind(holder)
    .bind(secs(STALE_AFTER))
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Run the handler once, outside any request (no actor), catching a panic
/// one bad run cannot stop the schedule.
pub(crate) async fn invoke(s: &Resolved, ctx: &AppCtx) -> anyhow::Result<()> {
    use tracing::Instrument;
    let fut = (s.run)(s.rt.clone(), ctx.clone());
    // A root span per run (telemetry), whatever task fired it.
    let span = tracing::info_span!(
        parent: None,
        "schedule",
        otel.name = %format!("schedule {} {}", s.module, s.name),
        otel.status_code = tracing::field::Empty,
        module = s.module,
        schedule = s.name,
    );
    let res = match tokio::spawn(fut.instrument(span.clone())).await {
        Ok(r) => r,
        Err(e) => Err(anyhow::anyhow!("schedule handler panicked: {e}")),
    };
    if res.is_err() {
        span.record("otel.status_code", "ERROR");
    }
    res
}

/// Claim `slot` and, if won, run it (heartbeating) and record the outcome.
/// `Ok(true)` when this caller ran it (whatever the handler returned; its
/// error is recorded on the claim row and logged, not propagated).
pub(crate) async fn fire(
    pool: &PgPool,
    ctx: &AppCtx,
    s: &Resolved,
    slot: DateTime<Utc>,
    holder: &str,
) -> anyhow::Result<bool> {
    if !claim(pool, s, slot, holder).await? {
        return Ok(false);
    }
    run_claimed(pool, ctx, s, slot, holder).await?;
    if let Err(e) = prune(pool, s, slot).await {
        tracing::warn!(module = s.module, schedule = s.name, error = %e,
            "pruning schedule claims failed");
    }
    Ok(true)
}

/// The handler's error is recorded on the claim row, not propagated.
async fn run_claimed(
    pool: &PgPool,
    ctx: &AppCtx,
    s: &Resolved,
    slot: DateTime<Utc>,
    holder: &str,
) -> anyhow::Result<()> {
    let heartbeat = spawn_heartbeat(pool.clone(), s, slot, holder.to_string());
    let outcome = invoke(s, ctx).await;
    heartbeat.abort();
    if let Err(e) = &outcome {
        tracing::warn!(module = s.module, schedule = s.name, slot = %slot, error = %e,
            "scheduled run failed");
    }
    let error = outcome.err().map(|e| format!("{e:#}"));
    finish(pool, s, slot, holder, error).await
}

/// Keeps the claim fresh while the run lasts: no replica takes it over.
fn spawn_heartbeat(
    pool: PgPool,
    s: &Resolved,
    slot: DateTime<Utc>,
    holder: String,
) -> tokio::task::JoinHandle<()> {
    let (module, name) = (s.module, s.name);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(HEARTBEAT).await;
            if let Err(e) = sqlx::query(
                "UPDATE omale.schedule_runs SET heartbeat_at = now() \
                 WHERE module = $1 AND schedule = $2 AND slot = $3 AND holder = $4",
            )
            .bind(module)
            .bind(name)
            .bind(to_offset(slot))
            .bind(&holder)
            .execute(&pool)
            .await
            {
                tracing::warn!(module, schedule = name, error = %e,
                    "schedule heartbeat failed");
            }
        }
    })
}

/// Only while still the holder: a run presumed dead and taken over leaves
/// the outcome to its successor.
async fn finish(
    pool: &PgPool,
    s: &Resolved,
    slot: DateTime<Utc>,
    holder: &str,
    error: Option<String>,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE omale.schedule_runs SET finished_at = now(), error = $5 \
         WHERE module = $1 AND schedule = $2 AND slot = $3 AND holder = $4",
    )
    .bind(s.module)
    .bind(s.name)
    .bind(to_offset(slot))
    .bind(holder)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// Retention: drop this schedule's claims before `slot` that are older than
/// [`RETAIN`] or beyond the latest [`RETAIN_ROWS`].
async fn prune(pool: &PgPool, s: &Resolved, slot: DateTime<Utc>) -> anyhow::Result<()> {
    sqlx::query(
        "DELETE FROM omale.schedule_runs \
         WHERE module = $1 AND schedule = $2 AND slot < $3 \
           AND (claimed_at < now() - make_interval(secs => $4) \
                OR slot < (SELECT slot FROM omale.schedule_runs \
                           WHERE module = $1 AND schedule = $2 \
                           ORDER BY slot DESC OFFSET $5 LIMIT 1))",
    )
    .bind(s.module)
    .bind(s.name)
    .bind(to_offset(slot))
    .bind(secs(RETAIN))
    .bind(RETAIN_ROWS - 1)
    .execute(pool)
    .await?;
    Ok(())
}

/// One pass at instant `at`: claim and run every schedule's latest slot at
/// or before `at`. The deterministic face of the loop (the test host's
/// `tick_schedules`). Returns the slots this caller ran.
#[cfg_attr(not(feature = "testing"), allow(dead_code))]
pub(crate) async fn tick(
    pool: &PgPool,
    ctx: &AppCtx,
    schedules: &[Resolved],
    at: DateTime<Utc>,
    holder: &str,
) -> anyhow::Result<Vec<(&'static str, &'static str, DateTime<Utc>)>> {
    let mut ran = Vec::new();
    for s in schedules {
        if let Some(slot) = s.timing.slot_at(at) {
            if fire(pool, ctx, s, slot, holder).await? {
                ran.push((s.module, s.name, slot));
            }
        }
    }
    Ok(ran)
}

/// Sleep until the wall clock (`now`) reaches `until` in chunks of at most
/// [`MAX_SLEEP`] (see there for why). `now` and `sleep` are injected for tests
/// to simulate suspend and clock steps.
async fn sleep_until_wall<N, S, F>(until: DateTime<Utc>, now: N, sleep: S)
where
    N: Fn() -> DateTime<Utc>,
    S: Fn(Duration) -> F,
    F: Future<Output = ()>,
{
    while let Ok(wait) = (until - now()).to_std() {
        if wait.is_zero() {
            return;
        }
        sleep(wait.min(MAX_SLEEP)).await;
    }
}

/// The schedule loops of a built app, started by `App::serve` once its
/// listeners are bound (or by a hand-rolled main via
/// `App::start_schedules`), never by `build`.
pub(crate) struct Loops {
    pub(crate) pool: PgPool,
    pub(crate) ctx: AppCtx,
    pub(crate) schedules: Vec<Resolved>,
    pub(crate) holder: String,
}

impl Loops {
    pub(crate) fn spawn(self) {
        spawn_loops(self.pool, self.ctx, self.schedules, self.holder)
    }
}

/// Spawn one background task per live schedule (serve mode only). Each
/// sleeps until its next slot, then claims the latest due slot (skipping
/// any it overran): one replica never overlaps a schedule with itself.
fn spawn_loops(pool: PgPool, ctx: AppCtx, schedules: Vec<Resolved>, holder: String) {
    for s in schedules {
        if matches!(s.timing, Timing::Off) {
            continue;
        }
        let (pool, ctx, holder) = (pool.clone(), ctx.clone(), holder.clone());
        tokio::spawn(async move {
            // Catch-up anchor: the latest claim, else "now" (no backfill on
            // a schedule's first deploy).
            let last = loop {
                match last_claim(&pool, &s).await {
                    Ok(c) => break c,
                    Err(e) => {
                        tracing::warn!(module = s.module, schedule = s.name, error = %e,
                            "schedule: reading the last claim failed; retrying");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
            };
            if let Some((slot, false)) = last {
                // The latest slot was claimed but never finished: watch it
                // until it finishes, is abandoned (take it over), or the
                // next slot comes due.
                recover(&pool, &ctx, &s, slot, &holder).await;
            }
            let mut cursor = last.map_or_else(Utc::now, |(slot, _)| slot);
            loop {
                let Some(next) = s.timing.next_after(cursor) else {
                    tracing::warn!(
                        module = s.module,
                        schedule = s.name,
                        "schedule has no future slot; stopping"
                    );
                    return;
                };
                sleep_until_wall(next, Utc::now, tokio::time::sleep).await;
                let Some(slot) = s.timing.slot_at(Utc::now()) else {
                    return;
                };
                if slot < next {
                    // Woke early (clock stepped back): go round again.
                    continue;
                }
                if let Err(e) = fire(&pool, &ctx, &s, slot, &holder).await {
                    tracing::warn!(module = s.module, schedule = s.name, error = %e,
                        "schedule claim failed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
                cursor = slot;
            }
        });
    }
}

/// Boot recovery of an unfinished latest `slot` (see [`spawn_loops`]).
async fn recover(pool: &PgPool, ctx: &AppCtx, s: &Resolved, slot: DateTime<Utc>, holder: &str) {
    let next = s.timing.next_after(slot);
    loop {
        if recovered(pool, ctx, s, slot, holder).await {
            return;
        }
        if next.is_some_and(|n| Utc::now() >= n) {
            return;
        }
        tokio::time::sleep(HEARTBEAT).await;
    }
}

/// One recovery attempt; `true` once there is nothing left to watch.
// Only log calls behind plain branches: the complexity lint counts tracing's macro expansion.
#[allow(clippy::cognitive_complexity)]
async fn recovered(
    pool: &PgPool,
    ctx: &AppCtx,
    s: &Resolved,
    slot: DateTime<Utc>,
    holder: &str,
) -> bool {
    match fire(pool, ctx, s, slot, holder).await {
        Ok(true) => {
            tracing::info!(module = s.module, schedule = s.name, slot = %slot,
                "schedule: re-ran an abandoned slot");
            true
        }
        Ok(false) => settled_elsewhere(pool, s, slot).await,
        Err(e) => {
            tracing::warn!(module = s.module, schedule = s.name, error = %e,
                "schedule: recovering an unfinished slot failed");
            false
        }
    }
}

/// Finished, or a later slot claimed meanwhile.
async fn settled_elsewhere(pool: &PgPool, s: &Resolved, slot: DateTime<Utc>) -> bool {
    matches!(
        last_claim(pool, s).await,
        Ok(Some((latest, finished))) if finished || latest != slot
    )
}

/// The latest claimed slot, and whether it finished.
async fn last_claim(pool: &PgPool, s: &Resolved) -> anyhow::Result<Option<(DateTime<Utc>, bool)>> {
    let row: Option<(time::OffsetDateTime, bool)> = sqlx::query_as(
        "SELECT slot, finished_at IS NOT NULL FROM omale.schedule_runs \
         WHERE module = $1 AND schedule = $2 ORDER BY slot DESC LIMIT 1",
    )
    .bind(s.module)
    .bind(s.name)
    .fetch_optional(pool)
    .await?;
    Ok(row.and_then(|(t, finished)| {
        Utc.timestamp_opt(t.unix_timestamp(), 0)
            .single()
            .map(|t| (t, finished))
    }))
}

pub(crate) const DDL: &str = r#"
    -- The primary key is the cross-replica exactly-once claim of a slot;
    -- a stale heartbeat_at on an unfinished claim lets another replica take
    -- it over.
    CREATE TABLE IF NOT EXISTS omale.schedule_runs (
        module       TEXT NOT NULL,
        schedule     TEXT NOT NULL,
        slot         TIMESTAMPTZ NOT NULL,
        holder       TEXT NOT NULL,
        claimed_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
        heartbeat_at TIMESTAMPTZ,
        finished_at  TIMESTAMPTZ,
        error        TEXT,
        PRIMARY KEY (module, schedule, slot)
    );
    ALTER TABLE omale.schedule_runs ADD COLUMN IF NOT EXISTS heartbeat_at TIMESTAMPTZ;
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    /// A 24h wait across a 10h suspend: the monotonic timer loses the
    /// suspended time, and the loop must notice the wall clock jumped rather
    /// than sleep the remaining monotonic time (it would wake 10h late).
    #[tokio::test]
    async fn waits_follow_the_wall_clock_across_a_suspend() {
        use std::sync::Mutex;
        let start = at("2026-01-15T09:00:00Z");
        let until = at("2026-01-16T09:00:00Z");
        let clock = Mutex::new(start);
        let slept = Mutex::new(Vec::<Duration>::new());
        sleep_until_wall(
            until,
            || *clock.lock().unwrap(),
            |d| {
                let mut c = clock.lock().unwrap();
                *c += chrono::Duration::from_std(d).unwrap();
                let mut s = slept.lock().unwrap();
                if s.len() == 1 {
                    // Suspended during the second sleep, until past `until`.
                    *c = until + chrono::Duration::minutes(5);
                }
                s.push(d);
                std::future::ready(())
            },
        )
        .await;
        let slept = slept.into_inner().unwrap();
        assert_eq!(slept.len(), 2, "returns once the wall clock is past");
        assert!(slept.iter().all(|d| *d <= MAX_SLEEP), "{slept:?}");

        // Clock stepped back: keeps waiting in bounded chunks until `until`.
        let clock = Mutex::new(until - chrono::Duration::seconds(95));
        let slept = Mutex::new(Vec::<Duration>::new());
        sleep_until_wall(
            until,
            || *clock.lock().unwrap(),
            |d| {
                *clock.lock().unwrap() += chrono::Duration::from_std(d).unwrap();
                slept.lock().unwrap().push(d);
                std::future::ready(())
            },
        )
        .await;
        assert_eq!(
            slept.into_inner().unwrap(),
            [MAX_SLEEP, MAX_SLEEP, MAX_SLEEP, Duration::from_secs(5)]
        );
    }
}
