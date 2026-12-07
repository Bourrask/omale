use std::time::{Duration, SystemTime};

use sqlx::PgPool;

use super::collect::flag;
use super::registry::{ModuleTopology, ReadEdge, ScheduleTopology, ScrapeFamily, Topology};
use super::{schedule_state, HostMetrics, ScheduleClaim, ScheduleState, SCHEDULE_GRACE};
use crate::events::RelaySource;
use crate::schedule::UnwiredSchedule;

impl HostMetrics {
    pub(super) async fn collect_database(
        &self,
        now: SystemTime,
    ) -> anyhow::Result<Vec<ScrapeFamily>> {
        let pool = &self.inner.host_pool;
        let mut out = database_size(pool).await?;
        let Some(topo) = self.inner.topology.get() else {
            return Ok(out);
        };
        out.push(module_storage(pool, &topo.modules).await?);
        out.extend(outbox_backlog(pool, topo).await?);
        out.push(dead_letters(pool, &topo.modules).await?);
        out.extend(self.collect_schedules(topo, now).await?);
        out.extend(replica_bootstrap(pool, &topo.edges).await?);
        Ok(out)
    }

    async fn collect_schedules(
        &self,
        topo: &Topology,
        now: SystemTime,
    ) -> anyhow::Result<Vec<ScrapeFamily>> {
        let rows = schedule_rows(&self.inner.host_pool).await?;
        let mut families = ScheduleFamilies::new();
        let due_at = now
            .checked_sub(SCHEDULE_GRACE)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        for schedule in &topo.schedules {
            let row = rows
                .iter()
                .find(|r| r.module == schedule.module && r.schedule == schedule.name);
            let state = self.schedule_state_of(schedule, row, due_at);
            families.push(schedule, row, state);
        }
        for UnwiredSchedule { module, name, .. } in &topo.unwired_schedules {
            families
                .unwired
                .push(&[("module", module), ("schedule", name)], 1.0);
        }
        Ok(families.into_vec())
    }

    fn schedule_state_of(
        &self,
        schedule: &ScheduleTopology,
        row: Option<&ScheduleRow>,
        due_at: SystemTime,
    ) -> ScheduleState {
        let claim = row.map(|r| ScheduleClaim {
            slot: from_unix(r.slot),
            finished: r.finished,
            failed: r.failed,
            heartbeat_age: Duration::from_secs_f64(r.heartbeat_age.max(0.0)),
        });
        let due = schedule
            .timing
            .slot_at(due_at.into())
            .map(|t: chrono::DateTime<chrono::Utc>| SystemTime::from(t));
        schedule_state(due, self.inner.started, claim.as_ref())
    }
}

async fn database_size(pool: &PgPool) -> anyhow::Result<Vec<ScrapeFamily>> {
    let (size, connections): (f64, f64) = sqlx::query_as(
        "SELECT pg_database_size(current_database())::float8, \
                (SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database())::float8",
    )
    .fetch_one(pool)
    .await?;
    let mut size_f = ScrapeFamily::gauge("omale_db_size_bytes", "Size of the host database");
    size_f.push(&[], size);
    let mut conns = ScrapeFamily::gauge(
        "omale_db_connections",
        "Server-side connections to the host database (every instance)",
    );
    conns.push(&[], connections);
    Ok(vec![size_f, conns])
}

/// From the catalog; no domain rows are read.
async fn module_storage(pool: &PgPool, modules: &[ModuleTopology]) -> anyhow::Result<ScrapeFamily> {
    let schemas: Vec<String> = modules.iter().map(|m| m.schema.clone()).collect();
    let sizes: Vec<(String, f64)> = sqlx::query_as(
        "SELECT n.nspname::text, COALESCE(sum(pg_total_relation_size(c.oid)), 0)::float8 \
         FROM pg_namespace n \
         LEFT JOIN pg_class c ON c.relnamespace = n.oid AND c.relkind IN ('r', 'm', 'p') \
         WHERE n.nspname = ANY($1) GROUP BY n.nspname",
    )
    .bind(&schemas)
    .fetch_all(pool)
    .await?;
    let mut storage = ScrapeFamily::gauge(
        "omale_module_storage_bytes",
        "Tables + indexes + TOAST in each module's schema",
    );
    for m in modules {
        let bytes = sizes
            .iter()
            .find(|(s, _)| *s == m.schema)
            .map_or(0.0, |(_, b)| *b);
        storage.push(&[("module", m.name)], bytes);
    }
    Ok(storage)
}

async fn outbox_backlog(pool: &PgPool, topo: &Topology) -> anyhow::Result<Vec<ScrapeFamily>> {
    let mut backlog = ScrapeFamily::gauge(
        "omale_outbox_backlog",
        "Outbox rows not yet published by the relay",
    );
    let mut oldest = ScrapeFamily::gauge(
        "omale_outbox_oldest_age_seconds",
        "Age of the oldest unpublished outbox row (relay lag; 0 when empty)",
    );
    for m in &topo.modules {
        let (n, age) = outbox_lag(pool, topo.relay_source, m).await?;
        backlog.push(&[("module", m.name)], n as f64);
        oldest.push(&[("module", m.name)], age.unwrap_or(0.0).max(0.0));
    }
    Ok(vec![backlog, oldest])
}

/// Unpublished rows and the oldest one's age; under the log source the rows
/// stay, and "unpublished" means past the relay checkpoint.
async fn outbox_lag(
    pool: &PgPool,
    source: RelaySource,
    m: &ModuleTopology,
) -> anyhow::Result<(i64, Option<f64>)> {
    let schema = &m.schema;
    let row = match source {
        RelaySource::Table => {
            sqlx::query_as(&format!(
                "SELECT count(*), EXTRACT(EPOCH FROM now() - min(created_at))::float8 \
                 FROM \"{schema}\"._omale_outbox"
            ))
            .fetch_one(pool)
            .await?
        }
        RelaySource::Log => {
            sqlx::query_as(&format!(
                "SELECT count(*), EXTRACT(EPOCH FROM now() - min(created_at))::float8 \
                 FROM \"{schema}\"._omale_outbox WHERE seq > COALESCE( \
                   (SELECT seq FROM omale.relay_checkpoint WHERE module = $1), 0)"
            ))
            .bind(m.name)
            .fetch_one(pool)
            .await?
        }
    };
    Ok(row)
}

async fn dead_letters(pool: &PgPool, modules: &[ModuleTopology]) -> anyhow::Result<ScrapeFamily> {
    let dlq: Vec<(String, i64)> =
        sqlx::query_as("SELECT module, count(*) FROM omale.dlq GROUP BY module")
            .fetch_all(pool)
            .await?;
    let mut dead = ScrapeFamily::gauge(
        "omale_dlq_events",
        "Dead-lettered deliveries waiting in the DLQ, per consumer",
    );
    for m in modules {
        let n = dlq.iter().find(|(x, _)| x == m.name).map_or(0, |(_, n)| *n);
        dead.push(&[("module", m.name)], n as f64);
    }
    // Modules no longer composed keep their dead letters visible.
    for (module, n) in &dlq {
        if !modules.iter().any(|m| m.name == module) {
            dead.push(&[("module", module)], *n as f64);
        }
    }
    Ok(dead)
}

async fn replica_bootstrap(pool: &PgPool, edges: &[ReadEdge]) -> anyhow::Result<Vec<ScrapeFamily>> {
    let marks: Vec<(String, String, bool)> =
        sqlx::query_as("SELECT module, subject, snapshot_fed FROM omale.replica_bootstrap")
            .fetch_all(pool)
            .await?;
    let mut boot = ScrapeFamily::gauge(
        "omale_replica_bootstrapped",
        "Per replica edge: 1 once its first-boot bootstrap ran",
    );
    let mut fed = ScrapeFamily::gauge(
        "omale_replica_snapshot_fed",
        "Per replica edge: 1 when a producer snapshot fed it",
    );
    for edge in edges.iter().filter(|e| e.replica) {
        let (module, subject) = (edge.module, &edge.subject);
        // Marks hold the absolute subject; edges the declared one.
        let mark = marks
            .iter()
            .find(|(m, s, _)| m == module && (s == subject || s.ends_with(&format!(".{subject}"))));
        let labels = [("module", module), ("subject", subject.as_str())];
        boot.push(&labels, flag(mark.is_some()));
        fed.push(
            &labels,
            flag(mark.is_some_and(|(_, _, snapshot_fed)| *snapshot_fed)),
        );
    }
    Ok(vec![boot, fed])
}

#[derive(sqlx::FromRow)]
struct ScheduleRow {
    module: String,
    schedule: String,
    slot: f64,
    finished: bool,
    failed: bool,
    heartbeat_age: f64,
    last_run: Option<f64>,
    last_success: Option<f64>,
    failures: i64,
}

async fn schedule_rows(pool: &PgPool) -> anyhow::Result<Vec<ScheduleRow>> {
    Ok(sqlx::query_as(
        "WITH latest AS ( \
           SELECT DISTINCT ON (module, schedule) module, schedule, \
                  EXTRACT(EPOCH FROM slot)::float8 AS slot, \
                  finished_at IS NOT NULL AS finished, error IS NOT NULL AS failed, \
                  EXTRACT(EPOCH FROM now() - COALESCE(heartbeat_at, claimed_at))::float8 \
                    AS heartbeat_age \
           FROM omale.schedule_runs ORDER BY module, schedule, slot DESC), \
         agg AS ( \
           SELECT module, schedule, \
                  EXTRACT(EPOCH FROM max(finished_at))::float8 AS last_run, \
                  EXTRACT(EPOCH FROM max(finished_at) FILTER (WHERE error IS NULL))::float8 \
                    AS last_success, \
                  count(*) FILTER (WHERE error IS NOT NULL) AS failures \
           FROM omale.schedule_runs GROUP BY module, schedule) \
         SELECT l.module, l.schedule, l.slot, l.finished, l.failed, l.heartbeat_age, \
                a.last_run, a.last_success, a.failures \
         FROM latest l JOIN agg a USING (module, schedule)",
    )
    .fetch_all(pool)
    .await?)
}

struct ScheduleFamilies {
    failing: ScrapeFamily,
    stuck: ScrapeFamily,
    overdue: ScrapeFamily,
    running: ScrapeFamily,
    last_run: ScrapeFamily,
    last_success: ScrapeFamily,
    failures: ScrapeFamily,
    unwired: ScrapeFamily,
}

impl ScheduleFamilies {
    fn new() -> Self {
        Self {
            failing: ScrapeFamily::gauge(
                "omale_schedule_failing",
                "1 when the schedule's latest finished run failed",
            ),
            stuck: ScrapeFamily::gauge(
                "omale_schedule_stuck",
                "1 when a run is unfinished and its holder stopped heartbeating",
            ),
            overdue: ScrapeFamily::gauge(
                "omale_schedule_overdue",
                "1 when a slot came due since boot and nobody claimed it",
            ),
            running: ScrapeFamily::gauge("omale_schedule_running", "1 while a run is in progress"),
            last_run: ScrapeFamily::gauge(
                "omale_schedule_last_run_timestamp_seconds",
                "When the latest run finished (Unix time)",
            ),
            last_success: ScrapeFamily::gauge(
                "omale_schedule_last_success_timestamp_seconds",
                "When the latest successful run finished (Unix time)",
            ),
            failures: ScrapeFamily::gauge(
                "omale_schedule_failed_runs",
                "Failed runs among the retained claims (about a week)",
            ),
            unwired: ScrapeFamily::gauge(
                "omale_schedule_unwired",
                "Declared schedules left unregistered: a producer they need is unwired",
            ),
        }
    }

    fn push(
        &mut self,
        schedule: &ScheduleTopology,
        row: Option<&ScheduleRow>,
        state: ScheduleState,
    ) {
        let labels = [("module", schedule.module), ("schedule", schedule.name)];
        self.failing
            .push(&labels, flag(state == ScheduleState::Failing));
        self.stuck
            .push(&labels, flag(state == ScheduleState::Stuck));
        self.overdue
            .push(&labels, flag(state == ScheduleState::Overdue));
        self.running
            .push(&labels, flag(state == ScheduleState::Running));
        let Some(r) = row else {
            self.failures.push(&labels, 0.0);
            return;
        };
        if let Some(t) = r.last_run {
            self.last_run.push(&labels, t);
        }
        if let Some(t) = r.last_success {
            self.last_success.push(&labels, t);
        }
        self.failures.push(&labels, r.failures as f64);
    }

    fn into_vec(self) -> Vec<ScrapeFamily> {
        vec![
            self.failing,
            self.stuck,
            self.overdue,
            self.running,
            self.last_run,
            self.last_success,
            self.failures,
            self.unwired,
        ]
    }
}

fn from_unix(secs: f64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs_f64(secs.max(0.0))
}
