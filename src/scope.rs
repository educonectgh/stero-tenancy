use std::{
    error::Error,
    fmt,
    future::{Future, poll_fn},
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
    thread::{self, ThreadId},
};

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use crate::durable::DurableExecution;
use crate::{
    AuthorityVerifier, CentralGrant, TenantGrant, TenantId,
    authority::{Credential, Mode, TenantSnapshot},
    events::{
        EndingTenancy, InitializingTenancy, RevertedToCentralContext, RevertingToCentralContext,
        TenancyEnded, TenancyInitialized,
    },
};
use laravel::context::Context;

type Scope = Arc<Execution>;

struct Execution {
    credential: Credential,
    parent: Option<Scope>,
    open: AtomicBool,
    lifecycle: Option<Arc<TenantLifecycle>>,
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    durable: Option<Arc<DurableExecution>>,
}

struct TenantLifecycle {
    tenant: TenantId,
    central_parent: bool,
    started: AtomicBool,
    ending: AtomicBool,
    reverting: AtomicBool,
}

impl Execution {
    fn check_fresh(&self) -> Result<(), ScopeError> {
        if !self.open.load(Ordering::Acquire) {
            return Err(ScopeError::Stale);
        }
        if let Some(parent) = &self.parent {
            parent.check_fresh()?;
        }
        self.credential.check_fresh()
    }
}

// A suspended descendant may retain a parent pointer, but cannot revive the
// parent's authority after completion or cancellation.
struct CloseScope(Scope);

impl Drop for CloseScope {
    fn drop(&mut self) {
        self.0.open.store(false, Ordering::Release);
    }
}

tokio::task_local! {
    static ACTIVE_SCOPE: Option<Scope>;
}

/// A prospective operation does not satisfy the execution boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeError {
    Missing,
    Conflict,
    Stale,
    Unavailable,
}

impl fmt::Display for ScopeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Missing => "tenancy scope is missing",
            Self::Conflict => "operation conflicts with the active tenancy scope",
            Self::Stale => "tenancy authority is inactive or stale",
            Self::Unavailable => "tenancy authority is unavailable",
        })
    }
}

impl Error for ScopeError {}

fn active() -> Option<Scope> {
    ACTIVE_SCOPE.try_with(Clone::clone).ok().flatten()
}

pub(crate) fn actor_for(verifier: &AuthorityVerifier) -> crate::audit::Actor {
    use crate::audit::Actor;
    let Some(scope) = active() else {
        return Actor::Missing;
    };
    if !scope.credential.same_authority(verifier) {
        return Actor::Foreign;
    }
    match &scope.credential.mode {
        Mode::Central(_) => Actor::Central(scope.credential.actor),
        Mode::Tenant(id, _) => Actor::Tenant(verifier.tag(id)),
    }
}

fn current() -> Result<Scope, ScopeError> {
    let scope = active().ok_or(ScopeError::Missing)?;
    scope.check_fresh()?;
    Ok(scope)
}

/// Require a fresh, explicitly authorized central scope. Resource boundaries
/// must additionally match their own issuer via a verifier.
pub fn require_central() -> Result<(), ScopeError> {
    match &current()?.credential.mode {
        Mode::Central(_) => Ok(()),
        _ => Err(ScopeError::Conflict),
    }
}

pub(crate) fn require_central_for(verifier: &AuthorityVerifier) -> Result<(), ScopeError> {
    let scope = current()?;
    if scope.credential.same_authority(verifier)
        && matches!(&scope.credential.mode, Mode::Central(_))
    {
        Ok(())
    } else {
        Err(ScopeError::Conflict)
    }
}

/// Return the fresh active tenant's identifier. This is not an access grant.
pub fn current_tenant() -> Result<TenantId, ScopeError> {
    match &current()?.credential.mode {
        Mode::Tenant(id, _) => Ok(id.clone()),
        _ => Err(ScopeError::Conflict),
    }
}

/// Check identity only for application diagnostics. A protected resource must
/// also check its bound authority and incarnation, not just the local ID.
pub fn require_tenant(expected: &TenantId) -> Result<(), ScopeError> {
    match &current()?.credential.mode {
        Mode::Tenant(id, _) if id == expected => Ok(()),
        _ => Err(ScopeError::Conflict),
    }
}

/// Consume an independently issued central grant.
pub async fn run_central<F: Future>(
    grant: CentralGrant,
    operation: F,
) -> Result<F::Output, ScopeError> {
    let scope = admit(grant.0, false)?;
    let _close = CloseScope(scope.clone());
    run_scoped(Some(scope.clone()), scope.parent.clone(), operation).await
}

/// Consume an independently issued tenant grant. No identifier alone can enter
/// scope. Raw spawned tasks start unscoped and must acquire a new grant.
/// In a Laravel context, failed initialization listeners stop execution.
/// Listener errors without a corresponding scope error map to
/// [`ScopeError::Unavailable`]. Teardown notifications are best effort.
///
/// A tenant identifier is not a grant:
///
/// ```compile_fail
/// use stero_tenancy::{TenantId, run_tenant};
/// let id: TenantId = "school-a".parse().unwrap();
/// let _ = run_tenant(id, async {});
/// ```
pub async fn run_tenant<F: Future>(
    grant: TenantGrant,
    operation: F,
) -> Result<F::Output, ScopeError> {
    run_tenant_execution(grant, notify_tenant(operation))
        .await?
        .map_err(|error| {
            error
                .downcast_ref::<ScopeError>()
                .copied()
                .unwrap_or(ScopeError::Unavailable)
        })
}

pub(crate) async fn run_tenant_execution<F: Future>(
    grant: TenantGrant,
    operation: F,
) -> Result<F::Output, ScopeError> {
    let scope = admit(grant.0, Context::current().is_some())?;
    let parent = scope.parent.clone();
    let close = CloseScope(scope.clone());
    let output = run_scoped(Some(scope.clone()), parent.clone(), operation).await;
    drop(close);
    if output.is_ok()
        && let Some(lifecycle) = &scope.lifecycle
        && lifecycle.started.load(Ordering::Acquire)
    {
        let tenant = &lifecycle.tenant;
        run_scoped(parent.clone(), parent, async {
            if lifecycle.reverting.load(Ordering::Acquire) {
                let _ = RevertedToCentralContext {
                    tenant: tenant.clone(),
                }
                .dispatch()
                .await;
            }
            let _ = TenancyEnded {
                tenant: tenant.clone(),
            }
            .dispatch()
            .await;
        })
        .await?;
    }
    output
}

// Durable execution calls this only inside its admitted lease scope.
pub(crate) async fn notify_tenant<F: Future>(operation: F) -> laravel::Result<F::Output> {
    let scope = current()?;
    let Some(lifecycle) = &scope.lifecycle else {
        return Ok(operation.await);
    };
    lifecycle.started.store(true, Ordering::Release);
    let result = async {
        InitializingTenancy {
            tenant: lifecycle.tenant.clone(),
        }
        .dispatch()
        .await?;
        scope.check_fresh()?;
        TenancyInitialized {
            tenant: lifecycle.tenant.clone(),
        }
        .dispatch()
        .await?;
        scope.check_fresh()?;
        Ok(operation.await)
    }
    .await;
    end_tenant_notifications().await;
    result
}

// A pipeline calls this before closing its session. The execution boundary
// also calls it for direct execution and when startup or initialization fails.
pub(crate) async fn end_tenant_notifications() {
    let Ok(scope) = current() else {
        return;
    };
    let Some(lifecycle) = &scope.lifecycle else {
        return;
    };
    if !lifecycle.started.load(Ordering::Acquire) || lifecycle.ending.swap(true, Ordering::AcqRel) {
        return;
    }
    // Teardown notifications are best effort. Listener errors cannot replace
    // the operation result or interrupt cleanup and lease settlement.
    let _ = EndingTenancy {
        tenant: lifecycle.tenant.clone(),
    }
    .dispatch()
    .await;
    if lifecycle.central_parent && scope.check_fresh().is_ok() {
        lifecycle.reverting.store(true, Ordering::Release);
        let _ = RevertingToCentralContext {
            tenant: lifecycle.tenant.clone(),
        }
        .dispatch()
        .await;
    }
}

fn admit(credential: Credential, notify: bool) -> Result<Scope, ScopeError> {
    credential.check_fresh()?;
    let parent = active();
    if let Some(parent) = &parent {
        parent.check_fresh()?;
        // Central → tenant and same-mode nesting only, within one issuer.
        if !parent.credential.same_issuer(&credential)
            || (!matches!(&parent.credential.mode, Mode::Central(_))
                && parent.credential.mode != credential.mode)
        {
            return Err(ScopeError::Conflict);
        }
    }
    let lifecycle = match &credential.mode {
        Mode::Tenant(tenant, _) if notify => Some(Arc::new(TenantLifecycle {
            tenant: tenant.clone(),
            central_parent: parent
                .as_ref()
                .is_some_and(|parent| matches!(&parent.credential.mode, Mode::Central(_))),
            started: AtomicBool::new(false),
            ending: AtomicBool::new(false),
            reverting: AtomicBool::new(false),
        })),
        _ => None,
    };
    Ok(Arc::new(Execution {
        credential,
        parent: parent.clone(),
        open: AtomicBool::new(true),
        lifecycle,
        #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
        durable: parent.as_ref().and_then(|scope| scope.durable.clone()),
    }))
}

/// Poll an operation only inside the verifier's already-authorized central scope.
///
/// Callers without that scope receive [`ScopeError::Missing`] or
/// [`ScopeError::Conflict`] before the operation runs. This helper cannot
/// enter central scope. Use [`run_central`] with a grant for scope entry.
pub async fn within_central<F: Future>(
    verifier: &AuthorityVerifier,
    operation: F,
) -> Result<F::Output, ScopeError> {
    let scope = current()?;
    require_central_for(verifier)?;
    run_scoped(Some(scope.clone()), Some(scope), operation).await
}

pub(crate) fn require_owner(owner: &TenantSnapshot) -> Result<(), ScopeError> {
    owner.matches(&current()?.credential)
}

/// Poll an operation only inside the already-authorized tenant scope that
/// matches the owner's issuer, identity and generation.
///
/// Capture the owner snapshot in trusted code. A snapshot cannot enter a
/// scope or replace resource-specific checks such as durable database leases.
/// Use [`run_tenant`] with a grant for scope entry.
pub async fn within_tenant<F: Future>(
    owner: &TenantSnapshot,
    operation: F,
) -> Result<F::Output, ScopeError> {
    let scope = current()?;
    owner.matches(&scope.credential)?;
    run_scoped(Some(scope.clone()), Some(scope), operation).await
}

/// Return the active durable authority only through the owning lexical scope.
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub(crate) fn current_durable() -> Result<Option<Arc<DurableExecution>>, ScopeError> {
    Ok(current()?.durable.clone())
}

/// Install the durable execution context in a child scope. The closed flag and
/// exact parent check prevent retained descendants from reviving admission.
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub(crate) async fn with_durable_scope<F: Future>(
    context: Arc<DurableExecution>,
    operation: F,
) -> Result<F::Output, ScopeError> {
    let parent = current()?;
    if parent.durable.is_some() || !matches!(&parent.credential.mode, Mode::Tenant(_, _)) {
        return Err(ScopeError::Conflict);
    }
    let scope = Arc::new(Execution {
        credential: parent.credential.clone(),
        parent: Some(parent.clone()),
        open: AtomicBool::new(true),
        lifecycle: parent.lifecycle.clone(),
        #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
        durable: Some(context),
    });
    let _close = CloseScope(scope.clone());
    run_scoped(Some(scope), Some(parent), operation).await
}

fn check_parent(expected: Option<&Scope>) -> Result<(), ScopeError> {
    match (expected, active().as_ref()) {
        (None, None) => Ok(()),
        (Some(expected), Some(actual)) if Arc::ptr_eq(expected, actual) => actual.check_fresh(),
        (Some(_), None) => Err(ScopeError::Missing),
        _ => Err(ScopeError::Conflict),
    }
}

#[derive(PartialEq, Eq)]
enum PollContext {
    TokioTask(tokio::task::Id),
    OutsideTask(ThreadId),
}

impl PollContext {
    fn current() -> Self {
        match tokio::task::try_id() {
            Some(id) => Self::TokioTask(id),
            None => Self::OutsideTask(thread::current().id()),
        }
    }
}

async fn run_scoped<F: Future>(
    scope: Option<Scope>,
    parent: Option<Scope>,
    operation: F,
) -> Result<F::Output, ScopeError> {
    let origin = PollContext::current();
    let admitted = scope.clone();
    // Keep nested durable and native transaction futures out of the wrapper's
    // inline state so their stack footprint does not compound across scopes.
    let mut operation = Box::pin(operation);
    // Tokio reinstalls this task-local when dropping the owned future. Mask
    // tenancy during cleanup and expose the admitted scope only during a poll.
    let mut operation = pin!(ACTIVE_SCOPE.scope(None, async move {
        poll_fn(|context| {
            ACTIVE_SCOPE.sync_scope(admitted.clone(), || operation.as_mut().poll(context))
        })
        .await
    }));
    poll_fn(|context| {
        if PollContext::current() != origin {
            return Poll::Ready(Err(ScopeError::Conflict));
        }
        // Already submitted native effects cannot be undone by revocation.
        match check_parent(parent.as_ref())
            .and_then(|()| scope.as_ref().map_or(Ok(()), |scope| scope.check_fresh()))
        {
            Ok(()) => operation.as_mut().poll(context).map(Ok),
            Err(error) => Poll::Ready(Err(error)),
        }
    })
    .await
}
