//! Laravel Rust middleware for explicitly tenant-scoped routes.

use std::future::Future;

use laravel::http::{Middleware, Next, Request, Response, StatusCode};

use crate::{
    Authority, BoundRegistry, InvalidTenantId, LookupError, ScopeError, TenantGrant, TenantId,
    TenantRegistry, lookup_tenant, run_central, run_tenant,
};
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use crate::{
    durable::{DurableAuthority, DurableTenantGrant, run_durable_tenant},
    persistent_registry::RegistryError,
    resources::monitoring::{EventKind, Monitor},
};

/// Application policy for a caller and the tenant identifier selected by a route.
pub trait TenantAuthorizer: Send + Sync + 'static {
    /// Checks the caller in central scope before admission. Return `Ok(false)`
    /// when the caller is unauthenticated or lacks access to the requested tenant.
    fn allows(
        &self,
        request: &Request,
        tenant: &TenantId,
    ) -> impl Future<Output = laravel::Result<bool>> + Send;
}

type KeyParser = dyn Fn(&str) -> Result<TenantId, InvalidTenantId> + Send + Sync;

/// Resolves exactly one matched `{tenant}` route parameter and authorizes it
/// before running downstream middleware and the handler in tenant scope.
///
/// Register this as the outermost route middleware on tenant routes. Laravel
/// runs global and built-in route-file group middleware before route middleware.
/// The tenant scope ends when the downstream middleware returns its response.
pub struct ResolveTenant<R, A> {
    authority: Authority,
    registry: BoundRegistry<R>,
    authorizer: A,
    key_parser: Box<KeyParser>,
}

impl<R: TenantRegistry, A> ResolveTenant<R, A> {
    /// Trusted bootstrap supplies the issuer, central registry and policy.
    pub fn new(authority: Authority, registry: R, authorizer: A) -> Self {
        Self {
            registry: BoundRegistry::new(&authority.verifier(), registry),
            authority,
            authorizer,
            key_parser: Box::new(str::parse),
        }
    }

    /// Configure a trusted, explicit route key mapping at bootstrap.
    /// The policy must compare full canonical identities, not their payloads.
    pub fn with_key_parser(
        mut self,
        parser: impl Fn(&str) -> Result<TenantId, InvalidTenantId> + Send + Sync + 'static,
    ) -> Self {
        self.key_parser = Box::new(parser);
        self
    }
}

enum Resolution {
    Denied,
    Unavailable,
    Inconsistent,
    Authorized(TenantGrant),
}

impl<R: TenantRegistry + Send + 'static, A: TenantAuthorizer> Middleware for ResolveTenant<R, A> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(candidate) = tenant_parameter(&request, &*self.key_parser) else {
            return Ok(rejection(StatusCode::NOT_FOUND));
        };

        let verifier = self.authority.verifier();
        // Pin the incarnation before an async policy/registry lookup. Never
        // grant a newly activated incarnation on the basis of an old decision.
        let snapshot = verifier.snapshot_tenant(&candidate);
        let central = match self.authority.grant_central() {
            Ok(grant) => grant,
            Err(_) => return Ok(rejection(StatusCode::SERVICE_UNAVAILABLE)),
        };
        let resolution = run_central(central, async {
            if !self.authorizer.allows(&request, &candidate).await? {
                return Ok(Resolution::Denied);
            }

            match lookup_tenant(&self.registry, &candidate).await {
                Ok(Some(_)) => {}
                Ok(None) => return Ok(Resolution::Denied),
                Err(LookupError::Backend(_)) => return Ok(Resolution::Unavailable),
                Err(LookupError::MismatchedTenant) => return Ok(Resolution::Inconsistent),
                Err(LookupError::Scope(ScopeError::Stale | ScopeError::Unavailable)) => {
                    return Ok(Resolution::Unavailable);
                }
                Err(LookupError::Scope(_)) => return Ok(Resolution::Inconsistent),
            }
            // A central rotation also invalidates synchronous continuations.
            if verifier.require_central().is_err() {
                return Ok(Resolution::Unavailable);
            }

            let grant = snapshot.and_then(|owner| self.authority.grant_tenant(owner));
            Ok::<_, laravel::Error>(match grant {
                Ok(grant) => Resolution::Authorized(grant),
                Err(ScopeError::Stale) => Resolution::Denied,
                Err(ScopeError::Unavailable) => Resolution::Unavailable,
                Err(_) => Resolution::Inconsistent,
            })
        })
        .await;

        let grant = match resolution {
            Ok(Ok(Resolution::Authorized(grant))) => grant,
            Ok(Ok(Resolution::Denied)) => return Ok(rejection(StatusCode::NOT_FOUND)),
            Ok(Ok(Resolution::Unavailable)) | Err(ScopeError::Stale | ScopeError::Unavailable) => {
                return Ok(rejection(StatusCode::SERVICE_UNAVAILABLE));
            }
            Ok(Ok(Resolution::Inconsistent)) | Err(_) => {
                return Ok(rejection(StatusCode::INTERNAL_SERVER_ERROR));
            }
            Ok(Err(error)) => return Err(error),
        };

        match run_tenant(grant, next.run(request)).await {
            Ok(response) => Ok(no_store(response)),
            Err(ScopeError::Stale) => Ok(rejection(StatusCode::NOT_FOUND)),
            Err(ScopeError::Unavailable) => Ok(rejection(StatusCode::SERVICE_UNAVAILABLE)),
            Err(_) => Ok(rejection(StatusCode::INTERNAL_SERVER_ERROR)),
        }
    }
}

/// Opt-in resolver for durable admission. Observes the revision before
/// policy and consumes it only after policy permits the request. Denied
/// callers receive the same response even if the observation failed.
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub struct ResolveDurableTenant<A> {
    authority: DurableAuthority,
    bypass: bool,
    maintenance_status: StatusCode,
    authorizer: A,
    key_parser: Box<KeyParser>,
    monitor: Option<std::sync::Arc<Monitor>>,
}

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
impl<A> ResolveDurableTenant<A> {
    pub fn new(authority: DurableAuthority, authorizer: A) -> Self {
        Self {
            authority,
            bypass: false,
            maintenance_status: StatusCode::SERVICE_UNAVAILABLE,
            authorizer,
            key_parser: Box::new(str::parse),
            monitor: None,
        }
    }

    /// Record minimal trace metadata for admitted routes.
    pub fn with_monitor(mut self, monitor: std::sync::Arc<Monitor>) -> laravel::Result<Self> {
        monitor.check_registry(self.authority.registry())?;
        self.monitor = Some(monitor);
        Ok(self)
    }

    /// Opt in to a single x-tenancy-bypass header on this route.
    /// Normal request authorization still runs first.
    pub fn allow_maintenance_bypass(mut self) -> Self {
        self.bypass = true;
        self
    }

    /// Hide maintenance from authorized callers behind the usual 404 response.
    pub fn conceal_maintenance(mut self) -> Self {
        self.maintenance_status = StatusCode::NOT_FOUND;
        self
    }

    pub fn with_key_parser(
        mut self,
        parser: impl Fn(&str) -> Result<TenantId, InvalidTenantId> + Send + Sync + 'static,
    ) -> Self {
        self.key_parser = Box::new(parser);
        self
    }
}

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
enum DurableResolution {
    Denied,
    Failed(laravel::Error),
    Authorized(Box<DurableTenantGrant>),
}

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
impl<A: TenantAuthorizer> Middleware for ResolveDurableTenant<A> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(id) = tenant_parameter(&request, &*self.key_parser) else {
            return Ok(rejection(StatusCode::NOT_FOUND));
        };
        let central = match self.authority.grant_central() {
            Ok(grant) => grant,
            Err(_) => return Ok(rejection(StatusCode::SERVICE_UNAVAILABLE)),
        };
        let resolution = run_central(central, async {
            let observation = self.authority.observe(&id).await;
            if !self.authorizer.allows(&request, &id).await? {
                return Ok(DurableResolution::Denied);
            }
            Ok::<_, laravel::Error>(
                match observation
                    .and_then(|candidate| self.authority.authorize(candidate).map_err(Into::into))
                {
                    Ok(grant) => DurableResolution::Authorized(Box::new(grant)),
                    Err(error) => DurableResolution::Failed(error),
                },
            )
        })
        .await;

        let grant = match resolution {
            Ok(Ok(DurableResolution::Authorized(grant))) => *grant,
            Ok(Ok(DurableResolution::Denied)) => return Ok(rejection(StatusCode::NOT_FOUND)),
            Ok(Ok(DurableResolution::Failed(error))) => return Ok(durable_rejection(&error)),
            Ok(Err(error)) => return Err(error),
            Err(ScopeError::Stale | ScopeError::Unavailable) => {
                return Ok(rejection(StatusCode::SERVICE_UNAVAILABLE));
            }
            Err(_) => return Ok(rejection(StatusCode::INTERNAL_SERVER_ERROR)),
        };
        let mut headers = request.headers().get_all("x-tenancy-bypass").iter();
        let grant = match headers.next() {
            Some(value) if self.bypass && headers.next().is_none() && value.len() == 64 => {
                let Ok(token) = value.to_str() else {
                    return Ok(rejection(self.maintenance_status));
                };
                grant.with_maintenance_bypass(token)
            }
            Some(_) => return Ok(rejection(self.maintenance_status)),
            None => grant,
        };
        let mut request = request;
        request.headers_mut().remove("x-tenancy-bypass");
        match run_durable_tenant(grant, async {
            let Some(monitor) = &self.monitor else {
                return Ok(next.run(request).await);
            };
            use crate::resources::Outcome;
            let start = std::time::Instant::now();
            let response = next.run(request).await;
            let status = response.status();
            let outcome = if status.is_server_error() {
                Outcome::Failed
            } else if status.is_client_error() {
                Outcome::Denied
            } else {
                Outcome::Success
            };
            let elapsed_ms = start.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
            let _ = monitor
                .record_tenant(EventKind::Trace {
                    outcome,
                    elapsed_ms,
                })
                .await;
            Ok(response)
        })
        .await
        {
            Ok(response) => Ok(no_store(response)),
            Err(error)
                if error.downcast_ref::<RegistryError>() == Some(&RegistryError::Maintenance) =>
            {
                Ok(rejection(self.maintenance_status))
            }
            Err(error) => Ok(durable_rejection(&error)),
        }
    }
}

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
fn durable_rejection(error: &laravel::Error) -> Response {
    let status = match error.downcast_ref::<ScopeError>() {
        Some(ScopeError::Stale) => StatusCode::NOT_FOUND,
        Some(ScopeError::Unavailable) => StatusCode::SERVICE_UNAVAILABLE,
        Some(_) => StatusCode::INTERNAL_SERVER_ERROR,
        None if error.downcast_ref::<RegistryError>() == Some(&RegistryError::StaleRevision) => {
            StatusCode::NOT_FOUND
        }
        None => StatusCode::SERVICE_UNAVAILABLE,
    };
    rejection(status)
}

fn tenant_parameter(request: &Request, parser: &KeyParser) -> Option<TenantId> {
    let mut parameters = request
        .current_route()?
        .params()
        .iter()
        .filter_map(|(name, value)| (name == "tenant").then_some(value));
    let value = parameters.next()?;
    if parameters.next().is_some() {
        return None;
    }
    parser(value).ok()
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
