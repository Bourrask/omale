//! A debug console derived from the framework's own tables and the module
//! contracts: it needs no per-module UI code and covers modules you did
//! not write. It reads only framework-owned tables (outboxes, inboxes, the
//! DLQ), never domain tables. Depend on it from a dev binary only, so it
//! cannot exist in production: it reads, injects and replays every tenant's
//! events.
//!
//! The console page needs cargo feature `ui` (Node.js 22 + pnpm at build
//! time); the JSON API under `/_debug/api/` works without it.

mod assets;
mod contracts;
mod dlq;
mod es;
mod inject;
mod outbox;
mod overview;

use axum::routing::{get, post};
use axum::Router;
use omale::DebugSource;
use sqlx::PgPool;
use std::sync::Arc;

struct Console {
    pool: PgPool,
    modules: Vec<ModuleSchema>,
    contracts: Vec<omale::ContractSummary>,
}

struct ModuleSchema {
    module: String,
    schema: String,
}

impl Console {
    fn schema_of(&self, module: &str) -> Option<&str> {
        self.modules
            .iter()
            .find(|m| m.module == module)
            .map(|m| m.schema.as_str())
    }
}

/// Mount with `app.serve_with_operator(omale_debug::console(app.debug_source()))`,
/// which keeps it on the operator listener, operator only. Its absolute
/// `/_debug/...` URLs assume it sits at that listener's root.
pub fn console(src: DebugSource) -> Router {
    let state = Arc::new(Console {
        pool: src.host_pool,
        modules: src
            .modules
            .into_iter()
            .map(|(module, schema)| ModuleSchema { module, schema })
            .collect(),
        contracts: src.contracts,
    });
    Router::new()
        .route("/_debug", get(assets::index))
        // no-cache: a dev console must pick up a rebuilt bundle on reload.
        .route("/_debug/assets/app.js", get(assets::app_js))
        .route("/_debug/assets/app.css", get(assets::app_css))
        .route("/_debug/api/overview", get(overview::api_overview))
        .route("/_debug/api/contracts", get(contracts::api_contracts))
        .route("/_debug/api/outbox", get(outbox::api_outbox))
        .route("/_debug/api/event/{event_id}", get(outbox::api_event))
        .route("/_debug/api/es", get(es::api_es))
        .route("/_debug/api/es/{module}/stream", get(es::api_es_stream))
        .route("/_debug/api/dlq", get(dlq::api_dlq))
        .route("/_debug/api/dlq/replay/{id}", post(dlq::api_replay))
        .route("/_debug/api/inject", post(inject::api_inject))
        .with_state(state)
}
