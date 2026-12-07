//! The host database and the app context and metrics registry around it.

use std::sync::Arc;

use sqlx::PgPool;

use super::settings::Listen;
use crate::host::app_ctx::{AppCtx, AppCtxInner};
use crate::host::{Gated, Host};
use crate::metrics::HostMetrics;

pub(super) struct Connected {
    pub(super) host_pool: PgPool,
    pub(super) ctx: AppCtx,
    pub(super) metrics: HostMetrics,
    pub(super) metrics_token: Option<String>,
}

pub(super) async fn connect(host: &mut Host<Gated>, listen: &Listen) -> anyhow::Result<Connected> {
    let opts = crate::storage::quiet(listen.database_url.parse()?);
    // An inspection must leave the database exactly as it found it, even a
    // fresh one: nothing is provisioned and the owner connection cannot write.
    let opts = if host.inspect {
        opts.options([("default_transaction_read_only", "on")])
    } else {
        opts
    };
    let host_pool = host
        .pool_sizing
        .options(host.pool_sizing.host_max)
        .connect_with(opts)
        .await?;
    let deployment_id = if host.inspect {
        crate::storage::existing_deployment(&host_pool).await?
    } else {
        crate::storage::provision_host(&host_pool).await?
    };
    let metrics = HostMetrics::new(
        host_pool.clone(),
        deployment_id,
        std::mem::take(&mut host.build_version),
    );
    let metrics_token = host
        .metrics_token
        .take()
        .or_else(|| std::env::var("OMALE_METRICS_TOKEN").ok())
        .filter(|t| !t.trim().is_empty());
    let ctx = AppCtx {
        inner: Arc::new(AppCtxInner {
            host_pool: host_pool.clone(),
            deployment_id,
            op_mode: host.op_mode,
            inspect: host.inspect,
            metrics: metrics.clone(),
        }),
    };
    Ok(Connected {
        host_pool,
        ctx,
        metrics,
        metrics_token,
    })
}
