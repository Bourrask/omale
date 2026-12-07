use std::collections::BTreeMap;

use omale::{ApiRouter, AppCtx, Frontend, Listener, Module, ModuleCtx};
use serde::{de::Error as _, Deserialize, Deserializer};

use crate::{bundle, ID, SHARED};

/// The `[shell]` config section; a product shell built on
/// [`Bundle`](crate::Bundle) reuses it for its own section.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    pub title: String,
    /// Module id → absolute entry URLs replacing that module's manifest
    /// entries: one remote can be served by its own Vite dev server for
    /// hot reload inside the live shell.
    pub remote_overrides: BTreeMap<String, RemoteOverride>,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            title: "omale".into(),
            remote_overrides: BTreeMap::new(),
        }
    }
}

/// One module's dev entries, per surface. Each listener applies only its own
/// surface's entry: the operator page loading a user entry finds none of its
/// routes. A bare string is the user surface alone, the usual case; an
/// operator page is never overridden by accident.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteOverride {
    pub user: Option<String>,
    pub operator: Option<String>,
}

impl RemoteOverride {
    pub fn for_listener(&self, listener: Listener) -> Option<&str> {
        match listener {
            Listener::App => self.user.as_deref(),
            Listener::Operator => self.operator.as_deref(),
        }
    }
}

impl<'de> Deserialize<'de> for RemoteOverride {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            User(String),
            Surfaces(Surfaces),
        }
        // A misspelt surface would otherwise be dropped silently.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Surfaces {
            user: Option<String>,
            operator: Option<String>,
        }
        match Raw::deserialize(d) {
            Ok(Raw::User(user)) => Ok(Self {
                user: Some(user),
                operator: None,
            }),
            Ok(Raw::Surfaces(Surfaces { user, operator })) => Ok(Self { user, operator }),
            Err(_) => Err(D::Error::custom(
                "a remote_overrides entry is an entry URL (user surface) or a table with 
                 `user` and/or `operator` entry URLs",
            )),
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
