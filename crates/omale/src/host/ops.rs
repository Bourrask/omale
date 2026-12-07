//! The ops command mode on a built app: module ops plus the built-in `host`
//! and `config` namespaces, available in every binary without any module
//! declaring them.

use super::App;
use crate::module::ops::OpArgs;

impl App {
    /// For tests and hand-rolled mains; binaries go through `Host::run`.
    pub async fn run_op(&self, module: &str, name: &str, args: OpArgs) -> anyhow::Result<()> {
        let span = tracing::info_span!(
            parent: None,
            "op",
            otel.name = %format!("op {module} {name}"),
            otel.status_code = tracing::field::Empty,
            omale.module = module,
            omale.op = name,
        );
        let res =
            tracing::Instrument::instrument(self.run_op_untraced(module, name, args), span.clone())
                .await;
        if res.is_err() {
            span.record("otel.status_code", "ERROR");
        }
        res
    }

    async fn run_op_untraced(&self, module: &str, name: &str, args: OpArgs) -> anyhow::Result<()> {
        if module == "host" {
            return self.run_host_op(name, args).await;
        }
        if module == "config" {
            return self.run_config_op(name, args).await;
        }
        let op = self
            .ops
            .iter()
            .find(|o| o.module == module && o.name == name)
            .ok_or_else(|| anyhow::anyhow!("no op '{module} {name}'; run `op` to list"))?;
        let rt = self
            .runtimes
            .iter()
            .find(|rt| rt.module_name() == module)
            .expect("a declared op's module has a runtime")
            .clone();
        (op.run)(rt, self.ctx.clone(), args).await
    }

    async fn run_host_op(&self, name: &str, args: OpArgs) -> anyhow::Result<()> {
        match name {
            // build() already provisioned and migrated every module; this is
            // the named "do that and exit" command for deploy pipelines.
            "migrate" => {
                for rt in &self.runtimes {
                    println!("{:<24} schema {}", rt.module_name(), rt.schema());
                }
                println!("migrations applied: {} modules", self.runtimes.len());
                Ok(())
            }
            "rotate-credentials" => {
                let module = args.require("module")?;
                self.rotate_credentials(module).await
            }
            // Limiting each instance to publishing its own modules' prefixes is
            // what makes provenance derived from the wire trustworthy.
            "nats-permissions" => {
                println!("{}", self.nats_permissions);
                Ok(())
            }
            // No slot is claimed: the serving instances' own firings are
            // untouched, and their relay delivers what the handler stages.
            "run-schedule" => {
                let module = args.require("module")?;
                let schedule = args.require("name")?;
                let s = self
                    .schedules
                    .iter()
                    .find(|s| s.module == module && s.name == schedule)
                    .ok_or_else(|| {
                        if let Some(crate::schedule::UnwiredSchedule { missing, .. }) = self
                            .unwired_schedules
                            .iter()
                            .find(|u| u.module == module && u.name == schedule)
                        {
                            return anyhow::anyhow!(
                                "schedule '{module} {schedule}' is not registered: not wired \
                                 (no producer of {} reaches this instance)",
                                missing.join(", ")
                            );
                        }
                        let known: Vec<&str> = self
                            .schedules
                            .iter()
                            .filter(|s| s.module == module)
                            .map(|s| s.name)
                            .collect();
                        anyhow::anyhow!(
                            "no schedule '{module} {schedule}' (declared: {})",
                            if known.is_empty() {
                                "none".to_string()
                            } else {
                                known.join(", ")
                            }
                        )
                    })?;
                crate::schedule::invoke(s, &self.ctx).await?;
                println!("ran schedule {module} {schedule}");
                Ok(())
            }
            "dlq" => self.run_dlq_op(args).await,
            _ => anyhow::bail!("no op 'host {name}'; run `op` to list"),
        }
    }

    /// The producer's schema, for re-staging a dead letter into its outbox.
    pub(crate) fn schema_of(&self, module: &str) -> Option<String> {
        self.runtimes
            .iter()
            .find(|rt| rt.module_name() == module)
            .map(|rt| rt.schema().to_string())
    }

    /// Runs without the relay lease; the serving instances' relays publish
    /// what a replay re-stages.
    async fn run_dlq_op(&self, args: OpArgs) -> anyhow::Result<()> {
        use crate::events::dlq;
        let id = || -> anyhow::Result<Option<i64>> { args.get_parse::<i64>("id") };
        let schema_of = |m: &str| self.schema_of(m);
        match args.positional().next() {
            Some("list") => {
                let rows = dlq::list(&self.host_pool, args.get_nonempty("module")).await?;
                print!("{}", dlq::render(&rows));
                Ok(())
            }
            Some("replay") => match (id()?, args.get_nonempty("module")) {
                (Some(id), None) => {
                    let r = dlq::replay(&self.host_pool, &schema_of, id).await?;
                    println!("replayed {id} (event {}, outbox seq {})", r.event_id, r.seq);
                    Ok(())
                }
                (None, Some(module)) => {
                    let done = dlq::replay_consumer(&self.host_pool, &schema_of, module).await?;
                    for r in &done {
                        println!(
                            "replayed {} (event {}, outbox seq {})",
                            r.id, r.event_id, r.seq
                        );
                    }
                    println!("{} event(s) replayed for '{module}'", done.len());
                    Ok(())
                }
                _ => anyhow::bail!("replay takes id=<n> or module=<consumer>"),
            },
            Some("show") => {
                let id = id()?.ok_or_else(|| anyhow::anyhow!("show takes id=<n>"))?;
                let d = dlq::get(&self.host_pool, id)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("no dead letter {id}"))?;
                print!("{}", dlq::render_one(&d));
                Ok(())
            }
            Some("discard") => {
                let id = id()?.ok_or_else(|| anyhow::anyhow!("discard takes id=<n>"))?;
                let d = dlq::discard(&self.host_pool, id)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("no dead letter {id}"))?;
                println!("discarded {id} ({} for '{}')", d.subject, d.module);
                Ok(())
            }
            _ => anyhow::bail!(
                "usage: dlq list [module=<consumer>] | show id=<n> | replay id=<n> \
                 | replay module=<consumer> | discard id=<n>"
            ),
        }
    }

    /// The diff between the config files and the database. Changes nothing:
    /// the kinds' reads and dry-run previews run in a rolled-back transaction.
    pub async fn declared_plan(
        &self,
        module: Option<&str>,
        kind: Option<&str>,
    ) -> anyhow::Result<crate::declared::Plan> {
        self.declared
            .run(module, kind, crate::declared::Mode::Plan { previews: true })
            .await
    }

    /// One transaction per module under its advisory lock, through the kinds,
    /// which stage the module's own events. Idempotent.
    pub async fn declared_apply(
        &self,
        module: Option<&str>,
    ) -> anyhow::Result<crate::declared::Plan> {
        self.declared
            .run(module, None, crate::declared::Mode::Apply { boot: false })
            .await
    }

    /// Config TOML a deployment pastes into its files to adopt UI-made
    /// resources; managed ones too with `include_managed`.
    pub async fn declared_export(
        &self,
        module: Option<&str>,
        kind: Option<&str>,
        include_managed: bool,
    ) -> anyhow::Result<String> {
        self.declared.export(module, kind, include_managed).await
    }

    async fn run_config_op(&self, name: &str, args: OpArgs) -> anyhow::Result<()> {
        let words: Vec<&str> = args.positional().filter(|w| *w != "all").collect();
        let module = args.get_nonempty("module").or(words.first().copied());
        let kind = args.get_nonempty("kind").or(words.get(1).copied());
        match name {
            "plan" => {
                let plan = self.declared_plan(module, kind).await?;
                println!("{}", plan.render());
                Ok(())
            }
            "apply" => {
                anyhow::ensure!(
                    kind.is_none(),
                    "apply reconciles whole modules; drop the kind"
                );
                let plan = self.declared_apply(module).await?;
                println!("{}", plan.render());
                Ok(())
            }
            "export" => {
                let all = args.get("all").is_some();
                print!("{}", self.declared_export(module, kind, all).await?);
                Ok(())
            }
            _ => anyhow::bail!("no op 'config {name}'; run `op` to list"),
        }
    }

    /// Break-glass, after a credential leak. Running instances keep their open
    /// connections but fail auth on the next fresh one, so restart them right
    /// after.
    async fn rotate_credentials(&self, module: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.runtimes.iter().any(|rt| rt.module_name() == module),
            "no module '{module}' composed in this host"
        );
        anyhow::ensure!(
            std::env::var("OMALE_CREDENTIAL_KEY").map_or(true, |k| k.is_empty()),
            "credentials are derived from OMALE_CREDENTIAL_KEY; rotate by \
             changing the key and restarting every instance together"
        );
        let (database,): (String,) = sqlx::query_as("SELECT current_database()")
            .fetch_one(&self.host_pool)
            .await?;
        let role = crate::storage::module_role(&database, module);
        let password = uuid::Uuid::new_v4().simple().to_string();
        let mut tx = self.host_pool.begin().await?;
        // ALTER ROLE takes no bind parameters; both values are safe to
        // interpolate (a framework-derived identifier, a fresh uuid).
        sqlx::query(&format!(
            r#"ALTER ROLE "{role}" WITH PASSWORD '{password}'"#
        ))
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE omale.module_credentials SET password = $2 WHERE role = $1")
            .bind(&role)
            .bind(&password)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        println!("rotated credentials for '{module}' (role {role}); restart running instances");
        Ok(())
    }

    /// (module, name, about), built-ins first.
    pub fn op_list(&self) -> Vec<(&'static str, &'static str, &'static str)> {
        let builtins = [
            (
                "host",
                "migrate",
                "Provision + migrate every module, then exit",
            ),
            (
                "host",
                "rotate-credentials",
                "Break-glass: fresh password for a module's DB role (module=<id>)",
            ),
            (
                "host",
                "nats-permissions",
                "Print the NATS authorization this instance's module slice needs",
            ),
            (
                "host",
                "run-schedule",
                "Run one schedule's handler now, once (module=<id> name=<schedule>)",
            ),
            (
                "host",
                "dlq",
                "Dead letters: list [module=<consumer>], show id=<n>, replay id=<n> | module=<consumer>, discard id=<n>",
            ),
            (
                "config",
                "plan",
                "Diff declared resources (config files) against the database; changes nothing ([module] [kind])",
            ),
            (
                "config",
                "apply",
                "Reconcile the database with the declared resources ([module])",
            ),
            (
                "config",
                "export",
                "Print UI-made resources as config TOML to adopt them ([module] [kind] [all])",
            ),
        ];
        builtins
            .into_iter()
            .chain(self.ops.iter().map(|o| (o.module, o.name, o.about)))
            .collect()
    }
}
