//! The test host: every module composes into a test host; there is no
//! separate "service test" shape. Each [`spawn`] gets a throwaway database
//! (from `OMALE_TEST_DATABASE_URL`) that is dropped on a dedicated thread once
//! nothing can reach it, also after a test panics.

mod app;
mod db;
mod events;
mod http;
mod routes;
#[cfg(feature = "otel")]
mod spans;
mod stand_in;

pub use app::{spawn, spawn_on, spawn_serving_on, TestApp};
pub use db::TestDbUrl;
pub use events::assert_event_schema;
pub use routes::{routes_of, RouteEntry, RouteTable};
#[cfg(feature = "otel")]
pub use spans::{capture_traces, CapturedSpan, TraceCapture};
pub use stand_in::StandIn;
