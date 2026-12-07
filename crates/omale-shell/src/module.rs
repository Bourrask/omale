use std::collections::BTreeMap;

use omale::{ApiRouter, AppCtx, Frontend, Listener, Module, ModuleCtx};
use serde::Deserialize;

use crate::{bundle, ID, SHARED};

/// The `[shell]` config section; a product shell built on
/// [`Bundle`](crate::Bundle) reuses it for its own section.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    pub title: String,
    /// Module id → absolute entry URL replacing that module's manifest entry,
    /// so one remote can be served by its own Vite dev server for hot reload
    /// inside the live shell.
    pub remote_overrides: BTreeMap<String, String>,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            title: "omale".into(),
            remote_overrides: BTreeMap::new(),
        }
    }
}

const NOT_BUILT: &str = "omale-shell was built without feature `ui` (needs Node 22 + pnpm): add \
                         `features = [\"ui\"]` to its dependency";

pub struct Shell;

#[async_trait::async_trait]
impl Module for Shell {
    type Config = ShellConfig;

    fn name(&self) -> &'static str {
        ID
    }

    fn mount_at_root(&self) -> bool {
        true
    }

    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(bundle().router(mc.config(), Listener::App))
    }

    fn operator_routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(bundle().router(mc.config(), Listener::Operator))
    }

    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: None,
            operator: None,
            shared: SHARED,
        })
    }

    async fn start(&self, _mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        anyhow::ensure!(cfg!(feature = "ui"), NOT_BUILT);
        bundle().check(ID)
    }
}
