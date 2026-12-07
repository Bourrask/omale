//! The only sanctioned task spawns. A bare `tokio::spawn` drops the tracing
//! span and request actor: work a request hands off would no longer name who
//! caused it.

use crate::tenancy;

/// `tokio::spawn` carrying the current tracing span and request actor into
/// the task.
pub fn spawn<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    use tracing::Instrument;
    let actor = tenancy::current_actor();
    tokio::spawn(tenancy::with_actor(actor, fut).in_current_span())
}

/// `tokio::task::spawn_blocking` carrying the current tracing span and request
/// actor, as [`spawn`] does: a transaction opened inside `f` (e.g. via
/// `Handle::block_on`) stamps the same actor.
pub fn spawn_blocking<F, R>(f: F) -> tokio::task::JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let actor = tenancy::current_actor();
    let span = tracing::Span::current();
    tokio::task::spawn_blocking(move || span.in_scope(|| tenancy::with_actor_sync(actor, f)))
}
