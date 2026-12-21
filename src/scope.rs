use std::{
    error::Error,
    fmt,
    future::{Future, poll_fn},
    pin::pin,
    task::Poll,
};

use crate::TenantId;

#[derive(Clone, PartialEq, Eq)]
enum Scope {
    Central,
    Tenant(TenantId),
}

tokio::task_local! {
    static ACTIVE_SCOPE: Scope;
}

/// The current execution scope does not satisfy an operation's boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeError {
    /// The operation requires an explicit scope.
    Missing,
    /// The active scope does not permit the operation or scope transition.
    Conflict,
}

impl fmt::Display for ScopeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Missing => "tenancy scope is missing",
            Self::Conflict => "operation conflicts with the active tenancy scope",
        })
    }
}

impl Error for ScopeError {}

/// Requires an explicitly entered central scope.
pub fn require_central() -> Result<(), ScopeError> {
    check_current(|scope| (scope == &Scope::Central).then_some(()))
}

/// Returns the active tenant's identifier.
pub fn current_tenant() -> Result<TenantId, ScopeError> {
    check_current(|scope| match scope {
        Scope::Tenant(id) => Some(id.clone()),
        Scope::Central => None,
    })
}

/// Requires execution for the given tenant.
pub fn require_tenant(expected: &TenantId) -> Result<(), ScopeError> {
    check_current(|scope| match scope {
        Scope::Tenant(id) if id == expected => Some(()),
        _ => None,
    })
}

/// Runs an authorized operation in central scope. An active tenant scope
/// rejects central entry before the operation can run.
pub async fn run_central<F: Future>(operation: F) -> Result<F::Output, ScopeError> {
    run(Scope::Central, operation).await
}

/// Runs an authorized operation for a tenant. Entry is allowed from an
/// unscoped or central operation, or from the same tenant.
///
/// The scope follows the operation's future. Independently spawned tasks
/// start unscoped unless their own future explicitly enters a scope.
pub async fn run_tenant<F: Future>(id: TenantId, operation: F) -> Result<F::Output, ScopeError> {
    run(Scope::Tenant(id), operation).await
}

async fn run<F: Future>(scope: Scope, operation: F) -> Result<F::Output, ScopeError> {
    run_scoped(scope.clone(), || check_entry(&scope), operation).await
}

fn check_entry(requested: &Scope) -> Result<(), ScopeError> {
    match ACTIVE_SCOPE.try_with(|active| active == &Scope::Central || active == requested) {
        Ok(false) => Err(ScopeError::Conflict),
        Ok(true) | Err(_) => Ok(()),
    }
}

fn check_current<T>(check: impl FnOnce(&Scope) -> Option<T>) -> Result<T, ScopeError> {
    ACTIVE_SCOPE
        .try_with(check)
        .map_err(|_| ScopeError::Missing)?
        .ok_or(ScopeError::Conflict)
}

pub(crate) async fn within_central<F: Future>(operation: F) -> Result<F::Output, ScopeError> {
    run_scoped(Scope::Central, require_central, operation).await
}

pub(crate) async fn within_tenant<F: Future>(
    tenant: &TenantId,
    operation: F,
) -> Result<F::Output, ScopeError> {
    run_scoped(
        Scope::Tenant(tenant.clone()),
        || require_tenant(tenant),
        operation,
    )
    .await
}

async fn run_scoped<F: Future>(
    scope: Scope,
    check: impl Fn() -> Result<(), ScopeError>,
    operation: F,
) -> Result<F::Output, ScopeError> {
    // Install the scope for polling and cancellation only after entry is allowed.
    check()?;
    let mut operation = pin!(ACTIVE_SCOPE.scope(scope, operation));
    poll_fn(|context| {
        // A pending future can be resumed under a different enclosing scope.
        match check() {
            Ok(()) => operation.as_mut().poll(context).map(Ok),
            Err(error) => Poll::Ready(Err(error)),
        }
    })
    .await
}
