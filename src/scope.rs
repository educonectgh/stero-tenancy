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
};

type Scope = Arc<Execution>;

struct Execution {
    credential: Credential,
    parent: Option<Scope>,
    open: AtomicBool,
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    durable: Option<Arc<DurableExecution>>,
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
    run(grant.0, operation).await
}

/// Consume an independently issued tenant grant. No identifier alone can enter
/// scope. Raw spawned tasks start unscoped and must acquire a new grant.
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
    run(grant.0, operation).await
}

async fn run<F: Future>(credential: Credential, operation: F) -> Result<F::Output, ScopeError> {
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
    let scope = Arc::new(Execution {
        credential,
        parent: parent.clone(),
        open: AtomicBool::new(true),
        #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
        durable: parent.as_ref().and_then(|scope| scope.durable.clone()),
    });
    let _close = CloseScope(scope.clone());
    run_scoped(scope, parent, operation).await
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
    run_scoped(scope.clone(), Some(scope), operation).await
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
    run_scoped(scope.clone(), Some(scope), operation).await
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
        #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
        durable: Some(context),
    });
    let _close = CloseScope(scope.clone());
    run_scoped(scope, Some(parent), operation).await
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
    scope: Scope,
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
            ACTIVE_SCOPE.sync_scope(Some(admitted.clone()), || operation.as_mut().poll(context))
        })
        .await
    }));
    poll_fn(|context| {
        if PollContext::current() != origin {
            return Poll::Ready(Err(ScopeError::Conflict));
        }
        // Already submitted native effects cannot be undone by revocation.
        match check_parent(parent.as_ref()).and_then(|()| scope.check_fresh()) {
            Ok(()) => operation.as_mut().poll(context).map(Ok),
            Err(error) => Poll::Ready(Err(error)),
        }
    })
    .await
}
