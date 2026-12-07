//! Schedules run in serve mode only, each (module, schedule, slot) claimed
//! exactly once across every replica on the database; deployment config can
//! re-time or disable any of them.

use std::time::{Duration, SystemTime};

use omale::{AppCtx, DevAuthenticator, Host, Module, ModuleCtx, Op, Open, Schedule};

struct Ticker;

async fn fired(mc: &ModuleCtx<Ticker>, name: &str) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO fired (name) VALUES ($1)")
        .bind(name)
        .execute(mc.pool())
        .await?;
    Ok(())
}

#[async_trait::async_trait]
impl Module for Ticker {
    type Config = ();
    fn name(&self) -> &'static str {
        "ticker"
    }

    fn schedules(&self) -> Vec<Schedule<Self>> {
        vec![
            Schedule::every("tick", Duration::from_secs(3600), |mc, _ctx| async move {
                fired(&mc, "tick").await
            }),
            Schedule::cron("daily-report", "0 8 * * *", |mc, _ctx| async move {
                fired(&mc, "daily-report").await
            }),
            Schedule::cron(
                "paris",
                "CRON_TZ=Europe/Paris 0 9 * * *",
                |mc, _ctx| async move { fired(&mc, "paris").await },
            ),
        ]
    }

    fn ops(&self) -> Vec<Op<Self>> {
        vec![Op::new("noop", "does nothing", |_mc, _ctx, _args| async {
            Ok(())
        })]
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS fired \
             (name TEXT NOT NULL, at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp())",
        )
        .execute(mc.pool())
        .await?;
        Ok(())
    }
}

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Ticker)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

async fn fired_names(app: &omale::testing::TestApp) -> anyhow::Result<Vec<String>> {
    let mc = app.module_ctx::<Ticker>("ticker");
    Ok(
        sqlx::query_scalar("SELECT name FROM fired ORDER BY at, name")
            .fetch_all(mc.pool())
            .await?,
    )
}

/// `2026-01-15T<h>:<m>:<s>Z` — a winter day, so Paris is UTC+1.
fn jan15(h: u64, m: u64, s: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_768_435_200 + h * 3600 + m * 60 + s)
}

fn names(ran: &[(String, String, SystemTime)]) -> Vec<String> {
    let mut v: Vec<String> = ran.iter().map(|(_, n, _)| n.clone()).collect();
    v.sort();
    v
}

/// The test host never runs schedules on its own: tests stay
/// deterministic.
#[tokio::test]
async fn run_schedule_invokes_the_handler() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(fired_names(&app).await?.is_empty(), "test host runs none");
    app.run_schedule("ticker", "daily-report").await?;
    assert_eq!(fired_names(&app).await?, ["daily-report"]);
    assert!(app.run_schedule("ticker", "nope").await.is_err());
    Ok(())
}

/// Racing ticks at the same instant run the handler once; a later slot is
/// claimable again; slots follow the schedule's timezone.
#[tokio::test]
async fn a_slot_is_claimed_once_across_two_hosts() -> anyhow::Result<()> {
    let a = omale::testing::spawn(host()).await?;
    let b = omale::testing::spawn_on(host(), &a.database_url()).await?;

    // 09:10:30Z: tick's slot is 09:00Z, daily-report's 08:00Z, paris's
    // 08:00Z (09:00 Paris).
    let at = jan15(9, 10, 30);
    let (ra, rb) = tokio::join!(a.tick_schedules(at), b.tick_schedules(at));
    let mut ran = ra?;
    ran.extend(rb?);
    assert_eq!(names(&ran), ["daily-report", "paris", "tick"]);
    for (module, name, slot) in &ran {
        assert_eq!(module, "ticker");
        let want = match name.as_str() {
            "tick" => jan15(9, 0, 0),
            _ => jan15(8, 0, 0),
        };
        assert_eq!(*slot, want, "{name}");
    }
    assert_eq!(fired_names(&a).await?.len(), 3);

    // Same instant again, from either host: every slot is taken.
    assert!(a.tick_schedules(at).await?.is_empty());
    assert!(b.tick_schedules(at).await?.is_empty());

    // The next hour is a new slot for `tick` only.
    let ran = b.tick_schedules(jan15(10, 0, 5)).await?;
    assert_eq!(names(&ran), ["tick"]);
    assert_eq!(fired_names(&a).await?.len(), 4);
    Ok(())
}

/// Deployment config re-times or disables a schedule, also for a module with
/// no config of its own.
#[tokio::test]
async fn config_overrides_and_disables_schedules() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        host().config_toml("[ticker.schedules]\ntick = \"off\"\ndaily_report = \"30 3 * * *\"\n"),
    )
    .await?;
    let ran = app.tick_schedules(jan15(9, 10, 30)).await?;
    assert_eq!(names(&ran), ["daily-report", "paris"]);
    let report = ran.iter().find(|(_, n, _)| n == "daily-report").unwrap();
    assert_eq!(report.2, jan15(3, 30, 0));
    // A disabled schedule can still be run by hand.
    app.run_schedule("ticker", "tick").await?;

    let app = omale::testing::spawn(host().config_value(
        "ticker",
        serde_json::json!({"schedules": {"tick": "@every 15m"}}),
    ))
    .await?;
    let ran = app.tick_schedules(jan15(9, 10, 30)).await?;
    let tick = ran.iter().find(|(_, n, _)| n == "tick").unwrap();
    assert_eq!(tick.2, jan15(9, 0, 0));
    assert_eq!(app.tick_schedules(jan15(9, 16, 0)).await?.len(), 1);
    Ok(())
}

/// Env overrides, with `-` in a schedule name spelled `_`.
#[tokio::test]
async fn env_disables_a_schedule() -> anyhow::Result<()> {
    struct EnvTicker;
    #[async_trait::async_trait]
    impl Module for EnvTicker {
        type Config = ();
        fn name(&self) -> &'static str {
            "env-ticker"
        }
        fn schedules(&self) -> Vec<Schedule<Self>> {
            vec![Schedule::cron(
                "nightly-sweep",
                "0 2 * * *",
                |_mc, _ctx| async { Ok(()) },
            )]
        }
    }
    std::env::set_var("OMALE_CFG_ENV_TICKER__SCHEDULES__NIGHTLY_SWEEP", "off");
    let app = omale::testing::spawn(
        Host::new()
            .module(EnvTicker)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    assert!(app.tick_schedules(jan15(9, 0, 0)).await?.is_empty());
    Ok(())
}

/// A bad override fails the boot: a typo in the schedule name would
/// otherwise silently keep the default.
#[tokio::test]
async fn bad_overrides_fail_boot() -> anyhow::Result<()> {
    let err = omale::testing::spawn(host().config_toml("[ticker.schedules]\ntikc = \"off\"\n"))
        .await
        .err()
        .expect("unknown schedule name must fail");
    assert!(err.to_string().contains("tikc"), "{err}");
    let err =
        omale::testing::spawn(host().config_toml("[ticker.schedules]\ntick = \"every tuesday\"\n"))
            .await
            .err()
            .expect("bad expression must fail");
    assert!(err.to_string().contains("ticker"), "{err}");
    Ok(())
}

/// Two serving hosts on one database never run a slot twice.
#[tokio::test]
async fn serving_hosts_run_each_slot_once() -> anyhow::Result<()> {
    let probe = omale::testing::spawn(host()).await?;
    let url = probe.database_url();
    let every_second = || {
        host()
            .database_url(url.clone())
            .addr("127.0.0.1:0".parse().unwrap())
            .config_value(
                "ticker",
                serde_json::json!({"schedules": {"tick": "@every 1s"}}),
            )
    };
    let a = tokio::spawn(every_second().build().await?.serve());
    let b = tokio::spawn(every_second().build().await?.serve());
    let _stop = Abort([a, b]);

    let mc = probe.module_ctx::<Ticker>("ticker");
    let owner = sqlx::PgPool::connect(&url).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let (finished,): (i64,) = sqlx::query_as(
            "SELECT count(*) FROM omale.schedule_runs \
             WHERE module = 'ticker' AND schedule = 'tick' AND finished_at IS NOT NULL",
        )
        .fetch_one(&owner)
        .await?;
        let (ran,): (i64,) = sqlx::query_as("SELECT count(*) FROM fired WHERE name = 'tick'")
            .fetch_one(mc.pool())
            .await?;
        let (claimed,): (i64,) = sqlx::query_as(
            "SELECT count(*) FROM omale.schedule_runs WHERE module = 'ticker' AND schedule = 'tick'",
        )
        .fetch_one(&owner)
        .await?;
        assert!(
            finished <= ran && ran <= claimed,
            "finished {finished} ≤ ran {ran} ≤ claimed {claimed}"
        );
        if finished >= 3 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "background scheduler did not run (finished {finished})"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(())
}

/// An op must never fire a live deployment's schedules on the side.
#[tokio::test]
async fn op_mode_runs_no_schedules() -> anyhow::Result<()> {
    let probe = omale::testing::spawn(host()).await?;
    host()
        .database_url(probe.database_url())
        .config_value(
            "ticker",
            serde_json::json!({"schedules": {"tick": "@every 1s"}}),
        )
        .dispatch_op(omale::OpInvocation::Run {
            module: "ticker".into(),
            name: "noop".into(),
            args: omale::OpArgs::default(),
        })
        .await?;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(fired_names(&probe).await?.is_empty());
    Ok(())
}

/// Running a schedule by hand fires exactly that handler once, even when
/// `off`, and claims no slot: the serving instances' timetable is
/// untouched.
#[tokio::test]
async fn the_run_schedule_host_op_fires_one_handler_once() -> anyhow::Result<()> {
    let probe = omale::testing::spawn(host()).await?;
    let run = |name: &str| omale::OpInvocation::Run {
        module: "host".into(),
        name: "run-schedule".into(),
        args: omale::OpArgs::parse(&["module=ticker".to_string(), format!("name={name}")]),
    };
    host()
        .database_url(probe.database_url())
        .config_value(
            "ticker",
            serde_json::json!({"schedules": {"daily-report": "off"}}),
        )
        .dispatch_op(run("daily-report"))
        .await?;
    assert_eq!(fired_names(&probe).await?, ["daily-report"]);
    let owner = sqlx::PgPool::connect(&probe.database_url()).await?;
    assert_eq!(claims(&owner, "daily-report").await?, 0);

    let err = host()
        .database_url(probe.database_url())
        .dispatch_op(run("nope"))
        .await
        .expect_err("unknown schedule");
    let msg = err.to_string();
    assert!(msg.contains("no schedule 'ticker nope'"), "{msg}");
    assert!(msg.contains("daily-report"), "{msg}");
    assert_eq!(fired_names(&probe).await?, ["daily-report"]);
    Ok(())
}

async fn claims(owner: &sqlx::PgPool, schedule: &str) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM omale.schedule_runs WHERE module = 'ticker' AND schedule = $1",
    )
    .bind(schedule)
    .fetch_one(owner)
    .await?)
}

/// A built app that is never served, or whose bind fails, claims no slot: a
/// claim by a process that then exits would leave the slot started and never
/// run.
#[tokio::test]
async fn schedules_start_only_after_the_listeners_bind() -> anyhow::Result<()> {
    let probe = omale::testing::spawn(host()).await?;
    let url = probe.database_url();
    let owner = sqlx::PgPool::connect(&url).await?;
    let blocker = std::net::TcpListener::bind("127.0.0.1:0")?;
    let app = host()
        .database_url(url.clone())
        .addr(blocker.local_addr()?)
        .config_value(
            "ticker",
            serde_json::json!({"schedules": {"tick": "@every 1s"}}),
        )
        .build()
        .await?;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(claims(&owner, "tick").await?, 0, "built, not served");
    assert!(app.serve().await.is_err(), "the address is taken");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(claims(&owner, "tick").await?, 0, "the bind failed");
    assert!(fired_names(&probe).await?.is_empty());
    Ok(())
}

/// A claim whose holder stopped heartbeating is taken over; a live run's
/// fresh claim is not.
#[tokio::test]
async fn an_abandoned_claim_is_reclaimed_once_stale() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let owner = sqlx::PgPool::connect(&app.database_url()).await?;
    // tick's 09:00Z slot: its holder died five minutes ago.
    // daily-report's 08:00Z slot: still running, heartbeat fresh.
    sqlx::query(
        "INSERT INTO omale.schedule_runs \
           (module, schedule, slot, holder, claimed_at, heartbeat_at) VALUES \
         ('ticker', 'tick', to_timestamp($1), 'dead', \
          now() - interval '5 min', now() - interval '5 min'), \
         ('ticker', 'daily-report', to_timestamp($2), 'alive', now(), now())",
    )
    .bind(1_768_435_200f64 + 9.0 * 3600.0)
    .bind(1_768_435_200f64 + 8.0 * 3600.0)
    .execute(&owner)
    .await?;
    let ran = app.tick_schedules(jan15(9, 10, 30)).await?;
    assert_eq!(names(&ran), ["paris", "tick"]);
    let (holder, finished): (String, bool) = sqlx::query_as(
        "SELECT holder, finished_at IS NOT NULL FROM omale.schedule_runs \
         WHERE module = 'ticker' AND schedule = 'tick'",
    )
    .fetch_one(&owner)
    .await?;
    assert_ne!(holder, "dead");
    assert!(finished);
    assert!(app.tick_schedules(jan15(9, 10, 30)).await?.is_empty());
    Ok(())
}

/// The boot catch-up does not treat a claim abandoned mid-run (SIGTERM
/// during a rolling deploy) as done.
#[tokio::test]
async fn a_serving_host_re_runs_an_abandoned_latest_slot() -> anyhow::Result<()> {
    let probe = omale::testing::spawn(host()).await?;
    let url = probe.database_url();
    let owner = sqlx::PgPool::connect(&url).await?;
    // daily-report's latest slot (08:00Z today, or yesterday before 08:00).
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs();
    let mut slot = now / 86_400 * 86_400 + 8 * 3600;
    if slot > now {
        slot -= 86_400;
    }
    sqlx::query(
        "INSERT INTO omale.schedule_runs \
           (module, schedule, slot, holder, claimed_at, heartbeat_at) VALUES \
         ('ticker', 'daily-report', to_timestamp($1), 'dead', \
          now() - interval '5 min', now() - interval '5 min')",
    )
    .bind(slot as f64)
    .execute(&owner)
    .await?;
    let app = host()
        .database_url(url)
        .addr("127.0.0.1:0".parse()?)
        .config_toml("[ticker.schedules]\ntick = \"off\"\nparis = \"off\"\n")
        .build()
        .await?;
    let _stop = Abort([tokio::spawn(app.serve())]);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while fired_names(&probe).await?.is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the abandoned slot was not re-run"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(fired_names(&probe).await?, ["daily-report"]);
    Ok(())
}

/// Claims are pruned as schedules fire, but the latest slot always stays:
/// it anchors the catch-up.
#[tokio::test]
async fn claim_rows_are_pruned() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let owner = sqlx::PgPool::connect(&app.database_url()).await?;
    let nine = 1_768_435_200f64 + 9.0 * 3600.0;
    // 150 finished hourly tick claims before 09:00Z, recent.
    sqlx::query(
        "INSERT INTO omale.schedule_runs (module, schedule, slot, holder, finished_at) \
         SELECT 'ticker', 'tick', to_timestamp($1 - k * 3600), 'old', now() \
         FROM generate_series(1, 150) k",
    )
    .bind(nine)
    .execute(&owner)
    .await?;
    // Five daily-report claims claimed eight days ago.
    sqlx::query(
        "INSERT INTO omale.schedule_runs \
           (module, schedule, slot, holder, claimed_at, finished_at) \
         SELECT 'ticker', 'daily-report', to_timestamp($1 - 3600 - k * 86400), 'old', \
                now() - interval '8 days', now() - interval '8 days' \
         FROM generate_series(1, 5) k",
    )
    .bind(nine)
    .execute(&owner)
    .await?;
    let ran = app.tick_schedules(jan15(9, 10, 30)).await?;
    assert_eq!(names(&ran), ["daily-report", "paris", "tick"]);
    assert_eq!(claims(&owner, "tick").await?, 100);
    assert_eq!(claims(&owner, "daily-report").await?, 1);
    let latest: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM max(slot))::float8 FROM omale.schedule_runs \
         WHERE module = 'ticker' AND schedule = 'tick'",
    )
    .fetch_one(&owner)
    .await?;
    assert_eq!(latest, nine);
    Ok(())
}

/// A sub-second interval fails the boot rather than being silently
/// truncated.
#[tokio::test]
async fn a_sub_second_interval_fails_boot() {
    struct Fractional;
    impl Module for Fractional {
        type Config = ();
        fn name(&self) -> &'static str {
            "fractional"
        }
        fn schedules(&self) -> Vec<Schedule<Self>> {
            vec![Schedule::every(
                "poll",
                Duration::from_millis(1500),
                |_mc, _ctx| async { Ok(()) },
            )]
        }
    }
    let err = omale::testing::spawn(
        Host::new()
            .module(Fractional)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await
    .err()
    .expect("a 1.5s interval must fail boot");
    assert!(err.to_string().contains("whole seconds"), "{err}");
}

/// Aborts the served hosts when a test ends (pass or panic).
struct Abort<const N: usize>([tokio::task::JoinHandle<anyhow::Result<()>>; N]);

impl<const N: usize> Drop for Abort<N> {
    fn drop(&mut self) {
        for h in &self.0 {
            h.abort();
        }
    }
}
