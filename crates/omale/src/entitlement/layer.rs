use std::sync::Arc;

use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use http::StatusCode;

use super::gate::{enforce, org_param};
use super::{GateEnv, Requirements, RequiresState};

/// Gates the routes it wraps with exactly the module gate's semantics, for a
/// module serving several features. On an `{org_id}` route the org's grants
/// count only if the subject is a member there; elsewhere a membership in any
/// entitled org counts. Outside a module's router it fails closed (500).
pub fn requires(requirements: Requirements) -> RequiresLayer {
    RequiresLayer {
        requirements: Arc::new(requirements),
    }
}

/// Shorthand for `requires(Requirements::none().requires_producer::<E>())`.
pub fn requires_producer<E: crate::Event>() -> RequiresLayer {
    requires(Requirements::none().requires_producer::<E>())
}

#[derive(Clone)]
pub struct RequiresLayer {
    requirements: Arc<Requirements>,
}

impl<S> tower::Layer<S> for RequiresLayer {
    type Service = RequiresService<S>;
    fn layer(&self, inner: S) -> Self::Service {
        RequiresService {
            inner,
            requirements: self.requirements.clone(),
        }
    }
}

#[derive(Clone)]
pub struct RequiresService<S> {
    inner: S,
    requirements: Arc<Requirements>,
}

impl<S> tower::Service<Request> for RequiresService<S>
where
    S: tower::Service<Request, Response = Response> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = S::Error;
    type Future = futures::future::BoxFuture<'static, Result<Response, S::Error>>;

    fn poll_ready(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request) -> Self::Future {
        // `poll_ready` readied `self.inner`, and that instance must serve this
        // call; an unreadied clone stays behind.
        let clone = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, clone);
        let requirements = self.requirements.clone();
        Box::pin(async move {
            let (mut parts, body) = req.into_parts();
            let Some(env) = parts.extensions.get::<GateEnv>().cloned() else {
                tracing::error!("omale::requires outside a module router (failing closed)");
                return Ok(StatusCode::INTERNAL_SERVER_ERROR.into_response());
            };
            let params = {
                use axum::extract::FromRequestParts;
                axum::extract::RawPathParams::from_request_parts(&mut parts, &())
                    .await
                    .ok()
            };
            let st = RequiresState {
                entitlement: env.entitlement,
                requirements,
                module_essential: env.module_essential,
                grantless: env.grantless,
                wiring: env.wiring,
            };
            if let Err(resp) = enforce(
                &st,
                &parts.extensions,
                &parts.method,
                org_param(params.as_ref()),
            )
            .await
            {
                return Ok(resp);
            }
            inner.call(Request::from_parts(parts, body)).await
        })
    }
}
