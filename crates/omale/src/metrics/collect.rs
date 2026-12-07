use std::time::{Duration, SystemTime};

use sqlx::PgPool;

use super::process::process_families;
use super::registry::{ReadEdge, ScheduleTopology, ScrapeFamily, Topology};
use super::{
    schedule_state, CollectFn, HostMetrics, ScheduleClaim, ScheduleState, COLLECT_TIMEOUT,
    SCHEDULE_GRACE,
};
use crate::events::RelaySource;
use crate::schedule::UnwiredSchedule;

impl HostMetrics {
    pub(super) async fn refresh(&self) {
        let collectors: Vec<(&'static str, CollectFn)> =
            self.inner.collectors.lock().expect("metrics lock").clone();
        for (module, f) in collectors {
            let failed = match tokio::time::timeout(COLLECT_TIMEOUT, f()).await {
                Ok(Ok(())) => false,
                Ok(Err(e)) => {
                    tracing::warn!(module, error = %e, "metrics collector failed");
                    true
                }
                Err(_) => {
                    tracing::warn!(module, "metrics collector timed out");
                    true
                }
            };
            if failed {
                self.inner
                    .framework
                    .collect_errors
                    .get_or_create(&vec![("module".to_string(), module.to_string())])
                    .inc();
            }
        }
        let families = self.collect_framework().await;
        *self.inner.scraped.0.lock().expect("metrics lock") = families;
    }

    async fn collect_framework(&self) -> Vec<ScrapeFamily> {
        let inner = &self.inner;
        let now = SystemTime::now();
        let mut out = Vec::new();

        let mut build = ScrapeFamily::gauge(
            "omale_build_info",
            "Build and deployment identity (value always 1)",
        );
        build.push(
            &[
                ("omale_version", env!("CARGO_PKG_VERSION")),
                ("version", &inner.version),
                ("deployment", &inner.deployment),
            ],
            1.0,
        );
        out.push(build);
        let mut uptime =
            ScrapeFamily::gauge("omale_uptime_seconds", "Seconds since this host booted");
        uptime.push(&[], inner.started_at.elapsed().as_secs_f64());
        out.push(uptime);
        let mut start =
            ScrapeFamily::gauge("process_start_time_seconds", "Unix time this host booted");
        start.push(&[], unix(inner.started));
        out.push(start);
        out.extend(process_families());

        // Bounded: a stuck database must not hang the scrape.
        let db = tokio::time::timeout(COLLECT_TIMEOUT, self.collect_database(now)).await;
        let (up, mut db_families) = match db {
            Ok(Ok(fams)) => (1.0, fams),
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "metrics: database collection failed");
                (0.0, Vec::new())
            }
            Err(_) => {
                tracing::warn!("metrics: database collection timed out");
                (0.0, Vec::new())
            }
        };
        let mut db_up = ScrapeFamily::gauge("omale_db_up", "1 when the host database answers");
        db_up.push(&[], up);
        out.push(db_up);
        // Declared even without samples: alerts on them still see the
        // families while the database is down.
        for (name, help) in DB_FAMILIES {
            if !db_families.iter().any(|f| f.name == *name) {
                db_families.push(ScrapeFamily::gauge(name, help));
            }
        }
        out.extend(db_families);

        let mut pool_conns = ScrapeFamily::gauge(
            "omale_db_pool_connections",
            "Open connections per pool, by state",
        );
        let mut pool_max = ScrapeFamily::gauge("omale_db_pool_max", "Pool size limit");
        let mut pools: Vec<(&str, &PgPool)> = vec![("host", &inner.host_pool)];
        let mut module_info = ScrapeFamily::gauge(
            "omale_module_info",
            "Modules enabled in this instance (value 1)",
        );
        let mut edges = ScrapeFamily::gauge(
            "omale_edge_wired",
            "Per read edge (consume or replicate): 1 when a producer reaches this instance",
        );
        let mut relay_source = ScrapeFamily::gauge(
            "omale_relay_source_info",
            "The outbox relay source (value 1)",
        );
        if let Some(topo) = inner.topology.get() {
            for m in &topo.modules {
                pools.push((m.name, &m.pool));
                module_info.push(&[("module", m.name), ("schema", &m.schema)], 1.0);
            }
            for ReadEdge {
                module,
                subject,
                replica,
                wired,
            } in &topo.edges
            {
                edges.push(
                    &[
                        ("module", module),
                        ("subject", subject),
                        ("edge", if *replica { "replicate" } else { "consume" }),
                    ],
                    if *wired { 1.0 } else { 0.0 },
                );
            }
            relay_source.push(
                &[(
                    "source",
                    match topo.relay_source {
                        RelaySource::Table => "table",
                        RelaySource::Log => "log",
                    },
                )],
                1.0,
            );
        }
        for (name, pool) in pools {
            let size = pool.size() as f64;
            let idle = pool.num_idle() as f64;
            pool_conns.push(
                &[("pool", name), ("state", "active")],
                (size - idle).max(0.0),
            );
            pool_conns.push(&[("pool", name), ("state", "idle")], idle);
            pool_max.push(
                &[("pool", name)],
                pool.options().get_max_connections() as f64,
            );
        }
        out.extend([pool_conns, pool_max, module_info, edges, relay_source]);
        out.extend(self.collect_declared().await);
        out
    }

    /// A read-only plan without previews, bounded like the database families;
    /// on failure the families are declared empty.
    async fn collect_declared(&self) -> Vec<ScrapeFamily> {
        let mut managed = ScrapeFamily::gauge(
            "omale_declared_managed",
            "Declared resources managed by config, per module and kind",
        );
        let mut drift = ScrapeFamily::gauge(
            "omale_declared_drift",
            "Managed resources changed in the database since their last apply",
        );
        let mut pending = ScrapeFamily::gauge(
            "omale_declared_pending",
            "Changes `op config apply` would make (config files vs database)",
        );
        let mut failed = ScrapeFamily::gauge(
            "omale_declared_apply_failed",
            "1 when the module's last declared-resources apply failed (rolled back; serving on)",
        );
        let state = self.inner.topology.get().and_then(|t| t.declared.clone());
        if let Some(state) = &state {
            for (module, f) in state.failures() {
                failed.push(&[("module", module)], if f { 1.0 } else { 0.0 });
            }
        }
        if let Some(state) = state {
            match tokio::time::timeout(COLLECT_TIMEOUT, state.probe()).await {
                Ok(Ok(rows)) => {
                    for stat in rows {
                        let labels = [("module", stat.module), ("kind", stat.kind.as_str())];
                        managed.push(&labels, stat.managed as f64);
                        drift.push(&labels, stat.drifted as f64);
                        pending.push(&labels, stat.pending as f64);
                    }
                }
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "metrics: declared resources probe failed")
                }
                Err(_) => tracing::warn!("metrics: declared resources probe timed out"),
            }
        }
        vec![managed, drift, pending, failed]
    }

    async fn collect_database(&self, now: SystemTime) -> anyhow::Result<Vec<ScrapeFamily>> {
        let pool = &self.inner.host_pool;
        let mut out = Vec::new();

        let (size, connections): (f64, f64) = sqlx::query_as(
            "SELECT pg_database_size(current_database())::float8, \
                    (SELECT count(*) FROM pg_stat_activity \
                     WHERE datname = current_database())::float8",
        )
        .fetch_one(pool)
        .await?;
        let mut f = ScrapeFamily::gauge("omale_db_size_bytes", "Size of the host database");
        f.push(&[], size);
        out.push(f);
        let mut f = ScrapeFamily::gauge(
            "omale_db_connections",
            "Server-side connections to the host database (every instance)",
        );
        f.push(&[], connections);
        out.push(f);

        let Some(topo) = self.inner.topology.get() else {
            return Ok(out);
        };

        // From the catalog, so no domain rows are read.
        let schemas: Vec<String> = topo.modules.iter().map(|m| m.schema.clone()).collect();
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
        for m in &topo.modules {
            let bytes = sizes
                .iter()
                .find(|(s, _)| *s == m.schema)
                .map_or(0.0, |(_, b)| *b);
            storage.push(&[("module", m.name)], bytes);
        }
        out.push(storage);

        let mut backlog = ScrapeFamily::gauge(
            "omale_outbox_backlog",
            "Outbox rows not yet published by the relay",
        );
        let mut oldest = ScrapeFamily::gauge(
            "omale_outbox_oldest_age_seconds",
            "Age of the oldest unpublished outbox row (relay lag; 0 when empty)",
        );
        for m in &topo.modules {
            let schema = &m.schema;
            let (n, age): (i64, Option<f64>) = match topo.relay_source {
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
            backlog.push(&[("module", m.name)], n as f64);
            oldest.push(&[("module", m.name)], age.unwrap_or(0.0).max(0.0));
        }
        out.push(backlog);
        out.push(oldest);

        let dlq: Vec<(String, i64)> =
            sqlx::query_as("SELECT module, count(*) FROM omale.dlq GROUP BY module")
                .fetch_all(pool)
                .await?;
        let mut dead = ScrapeFamily::gauge(
            "omale_dlq_events",
            "Dead-lettered deliveries waiting in the DLQ, per consumer",
        );
        for m in &topo.modules {
            let n = dlq.iter().find(|(x, _)| x == m.name).map_or(0, |(_, n)| *n);
            dead.push(&[("module", m.name)], n as f64);
        }
        for (module, n) in &dlq {
            if !topo.modules.iter().any(|m| m.name == module) {
                dead.push(&[("module", module)], *n as f64);
            }
        }
        out.push(dead);

        out.extend(self.collect_schedules(topo, now).await?);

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
        for ReadEdge {
            module,
            subject,
            replica,
            ..
        } in &topo.edges
        {
            if !replica {
                continue;
            }
            // Marks hold the absolute subject; edges the declared one.
            let mark = marks.iter().find(|(m, s, _)| {
                m == module && (s == subject || s.ends_with(&format!(".{subject}")))
            });
            let labels = [("module", *module), ("subject", subject.as_str())];
            boot.push(&labels, if mark.is_some() { 1.0 } else { 0.0 });
            fed.push(
                &labels,
                if mark.is_some_and(|(_, _, snapshot_fed)| *snapshot_fed) {
                    1.0
                } else {
                    0.0
                },
            );
        }
        out.push(boot);
        out.push(fed);
        Ok(out)
    }

    async fn collect_schedules(
        &self,
        topo: &Topology,
        now: SystemTime,
    ) -> anyhow::Result<Vec<ScrapeFamily>> {
        #[derive(sqlx::FromRow)]
        struct Row {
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
        let rows: Vec<Row> = sqlx::query_as(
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
        .fetch_all(&self.inner.host_pool)
        .await?;

        let mut failing = ScrapeFamily::gauge(
            "omale_schedule_failing",
            "1 when the schedule's latest finished run failed",
        );
        let mut stuck = ScrapeFamily::gauge(
            "omale_schedule_stuck",
            "1 when a run is unfinished and its holder stopped heartbeating",
        );
        let mut overdue = ScrapeFamily::gauge(
            "omale_schedule_overdue",
            "1 when a slot came due since boot and nobody claimed it",
        );
        let mut running =
            ScrapeFamily::gauge("omale_schedule_running", "1 while a run is in progress");
        let mut last_run = ScrapeFamily::gauge(
            "omale_schedule_last_run_timestamp_seconds",
            "When the latest run finished (Unix time)",
        );
        let mut last_success = ScrapeFamily::gauge(
            "omale_schedule_last_success_timestamp_seconds",
            "When the latest successful run finished (Unix time)",
        );
        let mut failures = ScrapeFamily::gauge(
            "omale_schedule_failed_runs",
            "Failed runs among the retained claims (about a week)",
        );
        let mut unwired = ScrapeFamily::gauge(
            "omale_schedule_unwired",
            "Declared schedules left unregistered: a producer they need is unwired",
        );
        let due_at = now
            .checked_sub(SCHEDULE_GRACE)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        for ScheduleTopology {
            module,
            name,
            timing,
        } in &topo.schedules
        {
            let row = rows
                .iter()
                .find(|r| r.module == *module && r.schedule == *name);
            let claim = row.map(|r| ScheduleClaim {
                slot: from_unix(r.slot),
                finished: r.finished,
                failed: r.failed,
                heartbeat_age: Duration::from_secs_f64(r.heartbeat_age.max(0.0)),
            });
            let due = timing
                .slot_at(due_at.into())
                .map(|t: chrono::DateTime<chrono::Utc>| SystemTime::from(t));
            let state = schedule_state(due, self.inner.started, claim.as_ref());
            let labels = [("module", *module), ("schedule", *name)];
            let flag = |s: ScheduleState| if state == s { 1.0 } else { 0.0 };
            failing.push(&labels, flag(ScheduleState::Failing));
            stuck.push(&labels, flag(ScheduleState::Stuck));
            overdue.push(&labels, flag(ScheduleState::Overdue));
            running.push(&labels, flag(ScheduleState::Running));
            if let Some(r) = row {
                if let Some(t) = r.last_run {
                    last_run.push(&labels, t);
                }
                if let Some(t) = r.last_success {
                    last_success.push(&labels, t);
                }
                failures.push(&labels, r.failures as f64);
            } else {
                failures.push(&labels, 0.0);
            }
        }
        for UnwiredSchedule { module, name, .. } in &topo.unwired_schedules {
            unwired.push(&[("module", module), ("schedule", name)], 1.0);
        }
        Ok(vec![
            failing,
            stuck,
            overdue,
            running,
            last_run,
            last_success,
            failures,
            unwired,
        ])
    }
}

const DB_FAMILIES: &[(&str, &str)] = &[
    ("omale_db_size_bytes", "Size of the host database"),
    (
        "omale_db_connections",
        "Server-side connections to the host database (every instance)",
    ),
    (
        "omale_module_storage_bytes",
        "Tables + indexes + TOAST in each module's schema",
    ),
    (
        "omale_outbox_backlog",
        "Outbox rows not yet published by the relay",
    ),
    (
        "omale_outbox_oldest_age_seconds",
        "Age of the oldest unpublished outbox row (relay lag; 0 when empty)",
    ),
    (
        "omale_dlq_events",
        "Dead-lettered deliveries waiting in the DLQ, per consumer",
    ),
];

fn unix(t: SystemTime) -> f64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn from_unix(secs: f64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs_f64(secs.max(0.0))
}
