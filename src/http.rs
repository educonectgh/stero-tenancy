//! Laravel Rust middleware for explicitly tenant-scoped routes.

use std::future::Future;

use laravel::http::{Middleware, Next, Request, Response, StatusCode};

use crate::{LookupError, TenantId, TenantRegistry, lookup_tenant, run_central, run_tenant};

/// Application policy for a caller and the tenant identifier selected by a route.
pub trait TenantAuthorizer: Send + Sync + 'static {
    /// Checks the caller in central scope before registry lookup. Return `Ok(false)`
    /// when the caller is unauthenticated or lacks access to the requested tenant.
    fn allows(
        &self,
        request: &Request,
        tenant: &TenantId,
    ) -> impl Future<Output = laravel::Result<bool>> + Send;
}

/// Resolves exactly one matched `{tenant}` route parameter and authorizes it
/// before running downstream middleware and the handler in tenant scope.
///
/// Register this as the outermost route middleware on tenant routes. Laravel
/// runs global and built-in route-file group middleware before route middleware.
/// The tenant scope ends when the downstream middleware returns its response.
pub struct ResolveTenant<R, A> {
    registry: R,
    authorizer: A,
}

impl<R, A> ResolveTenant<R, A> {
    /// Builds route middleware using the application's central registry and policy.
    pub fn new(registry: R, authorizer: A) -> Self {
        Self {
            registry,
            authorizer,
        }
    }
}

impl<R: TenantRegistry + Send + 'static, A: TenantAuthorizer> Middleware for ResolveTenant<R, A> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(candidate) = tenant_parameter(&request) else {
            return Ok(rejection(StatusCode::NOT_FOUND));
        };

        let Ok(resolution) = run_central(async {
            if !self.authorizer.allows(&request, &candidate).await? {
                return Ok(Ok(None));
            }
            Ok::<_, laravel::Error>(lookup_tenant(&self.registry, &candidate).await)
        })
        .await
        else {
            return Ok(rejection(StatusCode::INTERNAL_SERVER_ERROR));
        };

        let tenant = match resolution? {
            Ok(Some(tenant)) => tenant,
            Ok(None) => return Ok(rejection(StatusCode::NOT_FOUND)),
            Err(LookupError::Backend(_)) => return Ok(rejection(StatusCode::SERVICE_UNAVAILABLE)),
            Err(LookupError::MismatchedTenant | LookupError::Scope(_)) => {
                return Ok(rejection(StatusCode::INTERNAL_SERVER_ERROR));
            }
        };

        match run_tenant(tenant, next.run(request)).await {
            Ok(response) => Ok(no_store(response)),
            Err(_) => Ok(rejection(StatusCode::INTERNAL_SERVER_ERROR)),
        }
    }
}

fn tenant_parameter(request: &Request) -> Option<TenantId> {
    let mut parameters = request
        .current_route()?
        .params()
        .iter()
        .filter_map(|(name, value)| (name == "tenant").then_some(value));
    let value = parameters.next()?;
    if parameters.next().is_some() {
        return None;
    }
    value.parse().ok()
}

fn rejection(status: StatusCode) -> Response {
    no_store(Response::new(status))
}

fn no_store(mut response: Response) -> Response {
    // The same URL can produce different responses for different callers.
    response.headers_mut().insert(
        laravel::http::header::CACHE_CONTROL,
        laravel::http::HeaderValue::from_static("no-store"),
    );
    response
}
