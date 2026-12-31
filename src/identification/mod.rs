//! Strict ingress for a dedicated Laravel application. Declare every route.
mod input;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use crate::durable::{DurableAuthority, DurableTenantGrant, run_durable_tenant};
use crate::{Authority, TenantGrant, TenantId, lifecycle::Pipeline, run_central};
use input::Selection;
pub use input::{Config, Host, Mode, Route};
use laravel::http::{HeaderValue, Middleware, Next, Request, Response, StatusCode, header};
use std::{collections::BTreeMap, future::Future, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Rejected,
    Unavailable,
}
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tenant request was not admitted")
    }
}
impl std::error::Error for Failure {}

/// Input only. The directory sees individual lookups, never a choice between matches.
#[derive(Clone, PartialEq, Eq)]
pub enum Hint {
    Domain(String),
    Subdomain(String),
    Either(String, String),
    Column(&'static str, String),
    External(String),
}

/// Returned fields must be exactly the requested, authorized projection.
/// Revision is opaque to the package and must change on reassignment.
#[derive(Clone, PartialEq, Eq)]
pub struct Observation {
    pub id: TenantId,
    pub revision: u64,
    pub related: BTreeMap<String, String>,
}

pub trait Directory: Send + Sync + 'static {
    /// RAII admission, held across bootstrap, request execution and reversion.
    type Permit: Send;
    fn find(
        &self,
        hint: &Hint,
        relations: &[&str],
    ) -> impl Future<Output = Result<Vec<Observation>, Failure>> + Send;
    /// Atomically check all original bindings (including both alternatives of
    /// Either), active status and revision before issuing an execution permit.
    fn admit(
        &self,
        hints: &[Hint],
        owner: &Observation,
    ) -> impl Future<Output = Result<Self::Permit, Failure>> + Send;
}

pub trait Policy: Send + Sync + 'static {
    fn tenant(
        &self,
        request: &Request,
        id: &TenantId,
    ) -> impl Future<Output = laravel::Result<bool>> + Send;
    fn central(&self, _: &Request) -> impl Future<Output = laravel::Result<bool>> + Send {
        async { Ok(false) }
    }
}

pub struct Gateway<D, P> {
    issuer: Authority,
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    durable: Option<DurableAuthority>,
    directory: D,
    policy: P,
    config: Config,
    pipeline: Pipeline,
    failure: Box<dyn Fn(Failure) -> StatusCode + Send + Sync>,
}

enum Grant {
    Local(TenantGrant),
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    Durable(Box<DurableTenantGrant>),
}

enum Decision<T> {
    Central,
    Tenant(Grant, Box<Observation>, T),
}

impl<D: Directory, P: Policy> Gateway<D, P> {
    pub fn new(
        issuer: Authority,
        directory: D,
        policy: P,
        config: Config,
        pipeline: Pipeline,
    ) -> Result<Self, Failure> {
        config.validate()?;
        if !pipeline.belongs_to(&issuer.verifier()) {
            return Err(Failure::Rejected);
        }
        Ok(Self {
            issuer,
            #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
            durable: None,
            directory,
            policy,
            config,
            pipeline,
            failure: Box::new(|e| match e {
                Failure::Rejected => StatusCode::NOT_FOUND,
                Failure::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            }),
        })
    }
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    pub(crate) fn with_admission(
        mut self,
        admission: &crate::durable::NativeAdmission,
    ) -> Result<Self, Failure> {
        if !self.issuer.verifier().same(&admission.issuer().verifier()) {
            return Err(Failure::Rejected);
        }
        self.durable = Some(admission.runtime());
        Ok(self)
    }

    pub(crate) fn verifier(&self) -> crate::AuthorityVerifier {
        self.issuer.verifier()
    }
    pub fn on_failure(
        mut self,
        handler: impl Fn(Failure) -> StatusCode + Send + Sync + 'static,
    ) -> Self {
        self.failure = Box::new(handler);
        self
    }
    fn reject(&self, reason: Failure) -> Response {
        let code = (self.failure)(reason);
        let code = if code.is_client_error() || code.is_server_error() {
            code
        } else {
            StatusCode::NOT_FOUND
        };
        no_store(Response::new(code))
    }

    async fn lookup(
        &self,
        hint: &Hint,
        relations: &[&str],
    ) -> Result<Option<Observation>, Failure> {
        let mut matches = self.directory.find(hint, relations).await?;
        if matches.len() > 1 {
            return Err(Failure::Rejected);
        }
        let found = matches.pop();
        if let Some(row) = &found
            && (row.related.len() != relations.len()
                || relations
                    .iter()
                    .any(|name| !row.related.contains_key(*name)))
        {
            return Err(Failure::Rejected);
        }
        Ok(found)
    }

    async fn resolve(&self, selection: &Selection<'_>) -> Result<Observation, Failure> {
        let mut owner = None;
        let relations = selection.route.relations;
        for hint in &selection.hints {
            let result = if let Hint::Either(host, label) = hint {
                let full = self.lookup(&Hint::Domain(host.clone()), relations).await?;
                let sub = self
                    .lookup(&Hint::Subdomain(label.clone()), relations)
                    .await?;
                if full.is_some() && sub.is_some() && full != sub {
                    return Err(Failure::Rejected);
                }
                full.or(sub)
            } else {
                self.lookup(hint, relations).await?
            };
            let found = result.ok_or(Failure::Rejected)?;
            if owner.as_ref().is_some_and(|prior| prior != &found) {
                return Err(Failure::Rejected);
            }
            owner = Some(found);
        }
        owner.ok_or(Failure::Rejected)
    }

    async fn decide(
        &self,
        request: &Request,
        s: &Selection<'_>,
    ) -> Result<Decision<D::Permit>, Failure> {
        if s.central {
            return self
                .policy
                .central(request)
                .await
                .map_err(|_| Failure::Unavailable)?
                .then_some(Decision::Central)
                .ok_or(Failure::Rejected);
        }
        let owner = self.resolve(s).await?;
        #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
        let candidate = if let Some(runtime) = &self.durable {
            let candidate = runtime
                .observe(&owner.id)
                .await
                .map_err(|_| Failure::Unavailable)?;
            if u64::try_from(candidate.revision().number()).ok() != Some(owner.revision) {
                return Err(Failure::Rejected);
            }
            Some((runtime, candidate))
        } else {
            None
        };
        let snapshot = self
            .issuer
            .verifier()
            .snapshot_tenant(&owner.id)
            .map_err(|_| Failure::Rejected)?;
        if !self
            .policy
            .tenant(request, &owner.id)
            .await
            .map_err(|_| Failure::Unavailable)?
        {
            return Err(Failure::Rejected);
        }
        if self.resolve(s).await? != owner {
            return Err(Failure::Rejected);
        }
        let permit = self.directory.admit(&s.hints, &owner).await?;
        let local = || {
            self.issuer
                .grant_tenant(snapshot)
                .map(Grant::Local)
                .map_err(|_| Failure::Rejected)
        };
        #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
        let grant = match candidate {
            Some((runtime, candidate)) => Grant::Durable(Box::new(
                runtime
                    .authorize(candidate)
                    .map_err(|_| Failure::Rejected)?,
            )),
            None => local()?,
        };
        #[cfg(not(any(feature = "sqlite", feature = "postgres", feature = "mysql")))]
        let grant = local()?;
        Ok(Decision::Tenant(grant, Box::new(owner), permit))
    }
    async fn dispatch(&self, mut request: Request, next: Next) -> Result<Response, Failure> {
        let s = self.config.select(&request)?;
        let central = self
            .issuer
            .grant_central()
            .map_err(|_| Failure::Unavailable)?;
        run_central(central, async {
            let decision = tokio::time::timeout(self.config.timeout, self.decide(&request, &s))
                .await
                .map_err(|_| Failure::Unavailable)??;
            self.issuer
                .verifier()
                .require_central()
                .map_err(|_| Failure::Unavailable)?;
            match decision {
                Decision::Central => Ok(next.run(request).await),
                Decision::Tenant(grant, owner, _permit) => {
                    if let Some(path) = s.rewrite {
                        let mut raw = request.into_http();
                        let mut parts = raw.uri().clone().into_parts();
                        let rewritten = match raw.uri().query() {
                            Some(query) => format!("{path}?{query}"),
                            None => path,
                        };
                        parts.path_and_query =
                            Some(rewritten.parse().map_err(|_| Failure::Rejected)?);
                        *raw.uri_mut() = parts.try_into().map_err(|_| Failure::Rejected)?;
                        request = Request::from_http(raw);
                    }
                    request.extensions_mut().insert(*owner);
                    let handler = async { Ok(next.run(request).await) };
                    match grant {
                        Grant::Local(grant) => self.pipeline.run(grant, handler).await,
                        #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
                        Grant::Durable(grant) => {
                            run_durable_tenant(*grant, async {
                                self.pipeline.run_current(handler).await?
                            })
                            .await
                        }
                    }
                    .map_err(|_| Failure::Unavailable)
                }
            }
        })
        .await
        .map_err(|_| Failure::Unavailable)?
    }
}
fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// An owned middleware handle for Laravel's global middleware stack.
pub struct Ingress<D, P>(pub Arc<Gateway<D, P>>);
impl<D: Directory, P: Policy> Middleware for Ingress<D, P> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        Ok(match Box::pin(self.0.dispatch(request, next)).await {
            Ok(response) => no_store(response),
            Err(e) => self.0.reject(e),
        })
    }
}

/// Reject forwarded requests at the raw edge, before Laravel strips headers
/// from untrusted peers. Serve this router directly on the dedicated listener.
pub async fn strict_router(app: laravel::Application) -> laravel::Result<laravel::axum::Router> {
    app.boot().await?;
    Ok(app
        .into_router()
        .layer(laravel::axum::middleware::map_request(check_edge)))
}

async fn check_edge(
    request: laravel::axum::extract::Request,
) -> Result<laravel::axum::extract::Request, StatusCode> {
    if input::forwarded(request.headers()) {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn raw_edge_rejects_even_if_direct_host_is_authorized() {
        for key in ["forwarded", "x-forwarded-host", "x-original-url"] {
            let raw = laravel::axum::http::Request::builder()
                .header("host", "a.test")
                .header(key, "b.test")
                .body(laravel::axum::body::Body::empty())
                .unwrap();
            assert_eq!(check_edge(raw).await.unwrap_err(), StatusCode::BAD_REQUEST);
        }
    }
}
