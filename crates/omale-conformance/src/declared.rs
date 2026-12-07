//! Declared-resources fixture: a toy
//! `shelf` module with two kinds — `tag` and `list`, a list referencing
//! tags by key — whose apply emits the module's normal event, plus an
//! operator-style route that refuses edits to managed tags. A second module,
//! `rack`, declares `slot`s referencing shelf lists across modules.

use omale::declared::{DeclaredKind, Kind, KindCx, PrepareCx, Ref};
use omale::{contract, enqueue, get, put, ApiError, ApiRouter, AppCtx, Event, Module, ModuleCtx};
use omale::{ModuleTx, Produces};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ShelfChanged {
    pub kind: String,
    pub key: String,
    pub op: String,
}

impl Event for ShelfChanged {
    const SUBJECT: &'static str = "conformance.shelf.changed";
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TagSpec {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListSpec {
    pub name: String,
    #[serde(default)]
    pub tags: Vec<Ref>,
    /// Stands for a file-backed body (an MJML template, say): read at
    /// prepare time relative to the declaring file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

/// The toy module. `default_tags` stands for product defaults a real module
/// takes from its builder.
#[derive(Default, Clone)]
pub struct Shelf {
    pub default_tags: Vec<(String, TagSpec)>,
}

impl Produces<ShelfChanged> for Shelf {}

async fn changed(
    tx: &mut ModuleTx<'_, Shelf>,
    kind: &str,
    key: &str,
    op: &str,
) -> anyhow::Result<()> {
    enqueue(
        tx,
        &ShelfChanged {
            kind: kind.into(),
            key: key.into(),
            op: op.into(),
        },
    )
    .await?;
    Ok(())
}

pub struct Tags {
    defaults: Vec<(String, TagSpec)>,
}

#[async_trait::async_trait]
impl Kind<Shelf> for Tags {
    type Spec = TagSpec;

    fn name(&self) -> &'static str {
        "tag"
    }

    fn defaults(&self) -> Vec<(String, TagSpec)> {
        self.defaults.clone()
    }

    fn prepare(&self, spec: TagSpec, _cx: &PrepareCx<'_, Shelf>) -> Result<TagSpec, String> {
        if spec.label.trim().is_empty() {
            return Err("label: must not be empty".into());
        }
        Ok(spec)
    }

    /// A rule over the whole declared set: at most one gold tag.
    fn check_all(&self, all: &[(&str, &TagSpec)]) -> Result<(), String> {
        let gold: Vec<&str> = all
            .iter()
            .filter(|(_, s)| s.color.as_deref() == Some("gold"))
            .map(|(k, _)| *k)
            .collect();
        if gold.len() > 1 {
            return Err(format!(
                "at most one gold tag (declared: {})",
                gold.join(", ")
            ));
        }
        Ok(())
    }

    async fn read(
        &self,
        _cx: &KindCx<'_, Shelf>,
        tx: &mut ModuleTx<'_, Shelf>,
    ) -> anyhow::Result<Vec<(String, TagSpec)>> {
        let rows: Vec<(String, String, Option<String>)> =
            sqlx::query_as("SELECT key, label, color FROM tags ORDER BY key")
                .fetch_all(tx.conn())
                .await?;
        Ok(rows
            .into_iter()
            .map(|(key, label, color)| (key, TagSpec { label, color }))
            .collect())
    }

    async fn create(
        &self,
        _cx: &KindCx<'_, Shelf>,
        tx: &mut ModuleTx<'_, Shelf>,
        key: &str,
        spec: &TagSpec,
    ) -> anyhow::Result<()> {
        sqlx::query("INSERT INTO tags (key, label, color) VALUES ($1, $2, $3)")
            .bind(key)
            .bind(&spec.label)
            .bind(&spec.color)
            .execute(tx.conn())
            .await?;
        changed(tx, "tag", key, "create").await
    }

    async fn update(
        &self,
        _cx: &KindCx<'_, Shelf>,
        tx: &mut ModuleTx<'_, Shelf>,
        key: &str,
        spec: &TagSpec,
    ) -> anyhow::Result<()> {
        sqlx::query("UPDATE tags SET label = $2, color = $3 WHERE key = $1")
            .bind(key)
            .bind(&spec.label)
            .bind(&spec.color)
            .execute(tx.conn())
            .await?;
        changed(tx, "tag", key, "update").await
    }

    async fn delete(
        &self,
        _cx: &KindCx<'_, Shelf>,
        tx: &mut ModuleTx<'_, Shelf>,
        key: &str,
    ) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM tags WHERE key = $1")
            .bind(key)
            .execute(tx.conn())
            .await?;
        changed(tx, "tag", key, "delete").await
    }
}

pub struct Lists;

#[async_trait::async_trait]
impl Kind<Shelf> for Lists {
    type Spec = ListSpec;

    fn name(&self) -> &'static str {
        "list"
    }

    fn references(&self, spec: &ListSpec) -> Vec<Ref> {
        spec.tags.clone()
    }

    fn prepare(&self, mut spec: ListSpec, cx: &PrepareCx<'_, Shelf>) -> Result<ListSpec, String> {
        if let Some(file) = spec.body_file.take() {
            spec.body = Some(cx.read_to_string(&file)?);
        }
        Ok(spec)
    }

    async fn read(
        &self,
        _cx: &KindCx<'_, Shelf>,
        tx: &mut ModuleTx<'_, Shelf>,
    ) -> anyhow::Result<Vec<(String, ListSpec)>> {
        let rows: Vec<(String, String, serde_json::Value, Option<String>)> =
            sqlx::query_as("SELECT key, name, tags, body FROM lists ORDER BY key")
                .fetch_all(tx.conn())
                .await?;
        rows.into_iter()
            .map(|(key, name, tags, body)| {
                Ok((
                    key,
                    ListSpec {
                        name,
                        tags: serde_json::from_value(tags)?,
                        body_file: None,
                        body,
                    },
                ))
            })
            .collect()
    }

    async fn create(
        &self,
        _cx: &KindCx<'_, Shelf>,
        tx: &mut ModuleTx<'_, Shelf>,
        key: &str,
        spec: &ListSpec,
    ) -> anyhow::Result<()> {
        sqlx::query("INSERT INTO lists (key, name, tags, body) VALUES ($1, $2, $3, $4)")
            .bind(key)
            .bind(&spec.name)
            .bind(serde_json::to_value(&spec.tags)?)
            .bind(&spec.body)
            .execute(tx.conn())
            .await?;
        changed(tx, "list", key, "create").await
    }

    async fn update(
        &self,
        _cx: &KindCx<'_, Shelf>,
        tx: &mut ModuleTx<'_, Shelf>,
        key: &str,
        spec: &ListSpec,
    ) -> anyhow::Result<()> {
        sqlx::query("UPDATE lists SET name = $2, tags = $3, body = $4 WHERE key = $1")
            .bind(key)
            .bind(&spec.name)
            .bind(serde_json::to_value(&spec.tags)?)
            .bind(&spec.body)
            .execute(tx.conn())
            .await?;
        changed(tx, "list", key, "update").await
    }

    async fn delete(
        &self,
        _cx: &KindCx<'_, Shelf>,
        tx: &mut ModuleTx<'_, Shelf>,
        key: &str,
    ) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM lists WHERE key = $1")
            .bind(key)
            .execute(tx.conn())
            .await?;
        changed(tx, "list", key, "delete").await
    }

    async fn preview(
        &self,
        _cx: &KindCx<'_, Shelf>,
        _tx: &mut ModuleTx<'_, Shelf>,
        _key: &str,
        spec: &ListSpec,
    ) -> anyhow::Result<Option<String>> {
        Ok(Some(format!("would hold {} tags", spec.tags.len())))
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TagRow {
    pub key: String,
    pub label: String,
    pub managed: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TagEdit {
    pub label: String,
}

#[async_trait::async_trait]
impl Module for Shelf {
    type Config = ();
    fn name(&self) -> &'static str {
        "shelf"
    }

    contract! {
        produces: [ShelfChanged],
    }

    fn declared(&self) -> Vec<DeclaredKind<Self>> {
        vec![
            DeclaredKind::new(Tags {
                defaults: self.default_tags.clone(),
            }),
            DeclaredKind::new(Lists),
        ]
    }

    fn migrator(&self) -> Option<sqlx::migrate::Migrator> {
        Some(sqlx::migrate!("./migrations_shelf"))
    }

    /// Writes on every start — what a read-only inspection boot (`op config
    /// plan`) must never run.
    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::query("INSERT INTO boots DEFAULT VALUES")
            .execute(mc.pool())
            .await?;
        Ok(())
    }

    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        let list_mc = mc.clone();
        let edit_mc = mc.clone();
        Some(
            ApiRouter::new()
                .api_route(
                    "/tags",
                    get(move || {
                        let mc = list_mc.clone();
                        async move {
                            let mut tx = mc.tx().await?;
                            let managed = omale::declared::managed_keys(&mut tx, "tag").await?;
                            let rows: Vec<(String, String)> =
                                sqlx::query_as("SELECT key, label FROM tags ORDER BY key")
                                    .fetch_all(tx.conn())
                                    .await?;
                            tx.commit().await?;
                            Ok::<_, ApiError>(axum::Json(
                                rows.into_iter()
                                    .map(|(key, label)| TagRow {
                                        managed: managed.contains(&key),
                                        key,
                                        label,
                                    })
                                    .collect::<Vec<_>>(),
                            ))
                        }
                    }),
                )
                .api_route(
                    "/tags/{key}",
                    put(
                        move |axum::extract::Path(key): axum::extract::Path<String>,
                              axum::Json(edit): axum::Json<TagEdit>| {
                            let mc = edit_mc.clone();
                            async move {
                                let mut tx = mc.tx().await?;
                                omale::declared::refuse_managed(&mut tx, "tag", &key).await?;
                                sqlx::query(
                                    "INSERT INTO tags (key, label) VALUES ($1, $2) \
                                     ON CONFLICT (key) DO UPDATE SET label = $2",
                                )
                                .bind(&key)
                                .bind(&edit.label)
                                .execute(tx.conn())
                                .await?;
                                tx.commit().await?;
                                Ok::<_, ApiError>(axum::Json(true))
                            }
                        },
                    ),
                ),
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotSpec {
    pub list: Ref,
}

#[derive(Default)]
pub struct Rack;

pub struct Slots;

#[async_trait::async_trait]
impl Kind<Rack> for Slots {
    type Spec = SlotSpec;

    fn name(&self) -> &'static str {
        "slot"
    }

    fn references(&self, spec: &SlotSpec) -> Vec<Ref> {
        vec![spec.list.clone()]
    }

    /// Slots may name shelf lists in a product without a shelf (they stand
    /// down); any other absent module is a typo.
    fn optional_targets(&self) -> &'static [&'static str] {
        &["shelf"]
    }

    async fn read(
        &self,
        _cx: &KindCx<'_, Rack>,
        tx: &mut ModuleTx<'_, Rack>,
    ) -> anyhow::Result<Vec<(String, SlotSpec)>> {
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, list FROM slots")
            .fetch_all(tx.conn())
            .await?;
        rows.into_iter()
            .map(|(k, l)| {
                Ok((
                    k,
                    SlotSpec {
                        list: Ref::parse(&l).map_err(anyhow::Error::msg)?,
                    },
                ))
            })
            .collect()
    }

    async fn create(
        &self,
        cx: &KindCx<'_, Rack>,
        tx: &mut ModuleTx<'_, Rack>,
        key: &str,
        spec: &SlotSpec,
    ) -> anyhow::Result<()> {
        let wired = cx.is_wired(&spec.list);
        sqlx::query("INSERT INTO slots (key, list, wired) VALUES ($1, $2, $3)")
            .bind(key)
            .bind(spec.list.to_string())
            .bind(wired)
            .execute(tx.conn())
            .await?;
        Ok(())
    }

    async fn update(
        &self,
        _cx: &KindCx<'_, Rack>,
        tx: &mut ModuleTx<'_, Rack>,
        key: &str,
        spec: &SlotSpec,
    ) -> anyhow::Result<()> {
        sqlx::query("UPDATE slots SET list = $2 WHERE key = $1")
            .bind(key)
            .bind(spec.list.to_string())
            .execute(tx.conn())
            .await?;
        Ok(())
    }

    async fn delete(
        &self,
        _cx: &KindCx<'_, Rack>,
        tx: &mut ModuleTx<'_, Rack>,
        key: &str,
    ) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM slots WHERE key = $1")
            .bind(key)
            .execute(tx.conn())
            .await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl Module for Rack {
    type Config = ();
    fn name(&self) -> &'static str {
        "rack"
    }

    fn declared(&self) -> Vec<DeclaredKind<Self>> {
        vec![DeclaredKind::new(Slots)]
    }

    fn migrator(&self) -> Option<sqlx::migrate::Migrator> {
        Some(sqlx::migrate!("./migrations_rack"))
    }
}
