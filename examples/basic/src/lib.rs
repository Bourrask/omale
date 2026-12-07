//! The smallest product exercising the framework end to end: a migration, an
//! org-scoped HTTP surface behind row-level security, an event produced
//! through the outbox and consumed transactionally, a directory saying who
//! belongs to which org, and a gated module. Read it top to bottom as a tour.

use axum::extract::Extension;
use axum::Json;
use omale::{
    contract, enqueue, get, org_scoped, post, Access, Ack, ApiError, ApiRouter, AppCtx, Consumes,
    Event, Host, MembershipChanged, Module, ModuleCtx, ModuleTx, OrgId, OrgScope, Produces,
    Requirements, Role, SubjectId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Every module of the product, and which one is the directory. The binary
/// adds the gate posture; the tests add an authenticator first.
pub fn host() -> Host {
    Host::new()
        .module(Tasks)
        .module(Members)
        .module(Reports)
        // Org membership is believed only from the declared directory: a
        // module cannot make anyone a member by publishing the record.
        .directory("members")
}

// Events are the only way modules talk to each other; `JsonSchema` makes the
// payload part of the published contract.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskCreated {
    pub org_id: String,
    pub task_id: Uuid,
    pub title: String,
}

impl Event for TaskCreated {
    // The host prefixes the producing module's id: published as
    // `tasks.task.created`.
    const SUBJECT: &'static str = "task.created";
}

pub struct Tasks;

// Declaring what a module produces is what lets `enqueue` compile: a module
// cannot emit an event it has not declared.
impl Produces<TaskCreated> for Tasks {}

#[async_trait::async_trait]
impl Consumes<TaskCreated> for Tasks {
    async fn handle(&self, ev: TaskCreated, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        // Self-consumption keeps the example to one business module while
        // exercising the full loop: outbox → relay → inbox dedup →
        // transactional handler.
        tracing::info!(org = %ev.org_id, title = %ev.title, "task counted");
        sqlx::query(
            "INSERT INTO task_stats (org_id, created) VALUES ($1, 1) \
             ON CONFLICT (org_id) DO UPDATE SET created = task_stats.created + 1",
        )
        .bind(&ev.org_id)
        .execute(tx.conn())
        .await?;
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Module for Tasks {
    type Config = ();
    fn name(&self) -> &'static str {
        "tasks"
    }

    fn migrator(&self) -> Option<sqlx::migrate::Migrator> {
        Some(sqlx::migrate!("./migrations/tasks"))
    }

    // Listed org tables get row-level security: a query outside an
    // org-bound transaction fails instead of returning every org's rows.
    fn org_tables(&self) -> &'static [&'static str] {
        &["tasks", "task_stats"]
    }

    // Org-scoped: `/orgs/{org_id}/...` is already the namespace; this
    // module owns its paths at root rather than nesting under `/tasks`.
    fn mount_at_root(&self) -> bool {
        true
    }

    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        let mc = mc.clone();
        Some(org_scoped(
            ApiRouter::new()
                .api_route("/tasks", post(create_task).get(list_tasks))
                .api_route("/tasks/stats", get(stats))
                .layer(Extension(mc)),
        ))
    }

    contract! {
        produces: [TaskCreated],
        consumes: [TaskCreated],
    }
}

// Request/response types derive `JsonSchema` because the OpenAPI document at
// `/openapi.json` is generated from them.
#[derive(Deserialize, JsonSchema)]
struct CreateTask {
    title: String,
}

#[derive(Serialize, JsonSchema)]
struct TaskRow {
    id: Uuid,
    title: String,
}

#[derive(Serialize, JsonSchema)]
struct CreatedId {
    id: Uuid,
}

#[derive(Serialize, JsonSchema)]
struct Stats {
    created: i64,
}

async fn create_task(
    scope: OrgScope,
    Extension(mc): Extension<ModuleCtx<Tasks>>,
    Json(body): Json<CreateTask>,
) -> Result<(axum::http::StatusCode, Json<CreatedId>), ApiError> {
    // The insert and the event share one transaction: consumers never see
    // an event for a task that was rolled back, nor miss one that committed.
    let mut tx = scope.tx(&mc).await?;
    let (id,): (Uuid,) =
        sqlx::query_as("INSERT INTO tasks (org_id, title) VALUES ($1, $2) RETURNING id")
            .bind(&scope.org().0)
            .bind(&body.title)
            .fetch_one(tx.conn())
            .await
            .map_err(anyhow::Error::from)?;
    enqueue(
        &mut tx,
        &TaskCreated {
            org_id: scope.org().0.clone(),
            task_id: id,
            title: body.title.clone(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok((axum::http::StatusCode::CREATED, Json(CreatedId { id })))
}

async fn list_tasks(
    scope: OrgScope,
    Extension(mc): Extension<ModuleCtx<Tasks>>,
) -> Result<Json<Vec<TaskRow>>, ApiError> {
    let mut tx = scope.tx(&mc).await?;
    // Deliberately no WHERE: row-level security keyed on the scope's org is
    // what filters; a forgotten clause cannot leak another org's rows.
    let rows: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT id, title FROM tasks ORDER BY created_at")
            .fetch_all(tx.conn())
            .await
            .map_err(anyhow::Error::from)?;
    Ok(Json(
        rows.into_iter()
            .map(|(id, title)| TaskRow { id, title })
            .collect(),
    ))
}

async fn stats(
    scope: OrgScope,
    Extension(mc): Extension<ModuleCtx<Tasks>>,
) -> Result<Json<Stats>, ApiError> {
    let mut tx = scope.tx(&mc).await?;
    let created: Option<(i64,)> = sqlx::query_as("SELECT created FROM task_stats")
        .fetch_optional(tx.conn())
        .await
        .map_err(anyhow::Error::from)?;
    Ok(Json(Stats {
        created: created.map(|(n,)| n).unwrap_or(0),
    }))
}

// The directory: org-scoped routes admit only members, and the host learns
// membership from `MembershipChanged` records this module publishes. A real
// directory takes invitations and sign-ups; this one only seeds the default
// dev subject into `acme`, giving the quickstart someone to act as.
pub struct Members;

impl Produces<MembershipChanged> for Members {}

const SEED: &[(&str, &str, &str)] = &[("acme", "dev", "owner")];

#[async_trait::async_trait]
impl Module for Members {
    type Config = ();
    fn name(&self) -> &'static str {
        "members"
    }

    fn migrator(&self) -> Option<sqlx::migrate::Migrator> {
        Some(sqlx::migrate!("./migrations/members"))
    }

    contract! {
        produces: [MembershipChanged]
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        // Published only when the row is new, in the same transaction: a
        // restart neither repeats the record nor loses it.
        let mut tx = mc.tx().await?;
        for (org, subject, role) in SEED {
            let inserted = sqlx::query(
                "INSERT INTO members (org_id, subject, role) VALUES ($1, $2, $3) \
                 ON CONFLICT DO NOTHING",
            )
            .bind(org)
            .bind(subject)
            .bind(role)
            .execute(tx.conn())
            .await?
            .rows_affected();
            if inserted == 1 {
                enqueue(
                    &mut tx,
                    &MembershipChanged {
                        subject: SubjectId(subject.to_string()),
                        org: OrgId(org.to_string()),
                        role: Some(Role(role.to_string())),
                    },
                )
                .await?;
            }
        }
        tx.commit().await
    }
}

// A second module behind the entitlement gate: its routes answer only for
// subjects entitled to `reports.premium`.
pub struct Reports;

#[async_trait::async_trait]
impl Module for Reports {
    type Config = ();
    fn name(&self) -> &'static str {
        "reports"
    }

    fn requires(&self) -> Requirements {
        // `Access::None` when no provider has an opinion, so a paid add-on is
        // never free by accident under an open gate.
        Requirements::feature("reports.premium").when_unclaimed(Access::None)
    }

    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        // Namespaced: mounts under `/reports` (the module id).
        Some(ApiRouter::new().api_route("/", get(|| async { "the premium report" })))
    }
}
