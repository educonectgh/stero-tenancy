use std::{error::Error, fmt, future::Future};

use crate::{AuthorityVerifier, ScopeError, TenantId, scope::within_central};

/// Storage contract for the application's central tenant registry.
///
/// Implementations use the application's central store. Trusted bootstrap
/// places the raw adapter in a [BoundRegistry], not in request handlers.
pub trait TenantRegistry: Sync {
    type Error;

    /// Returns the matching identifier, or None for an unknown tenant.
    fn find(
        &self,
        id: &TenantId,
    ) -> impl Future<Output = Result<Option<TenantId>, Self::Error>> + Send;
}

/// A central registry bound at bootstrap to its own authority. The raw
/// adapter and verifier are private, so callers cannot substitute an issuer.
pub struct BoundRegistry<R> {
    authority: AuthorityVerifier,
    inner: R,
}

impl<R: TenantRegistry> BoundRegistry<R> {
    /// Bind a trusted application's raw adapter once at bootstrap.
    pub fn new(authority: &AuthorityVerifier, inner: R) -> Self {
        Self {
            authority: authority.clone(),
            inner,
        }
    }
}

/// A central tenant lookup could not be completed.
#[derive(Debug, PartialEq, Eq)]
pub enum LookupError<E> {
    Scope(ScopeError),
    Backend(E),
    MismatchedTenant,
}

impl<E> fmt::Display for LookupError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scope(error) => error.fmt(formatter),
            Self::Backend(_) => formatter.write_str("central tenant registry lookup failed"),
            Self::MismatchedTenant => formatter.write_str("registry returned a different tenant"),
        }
    }
}

impl<E: Error + 'static> Error for LookupError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Scope(error) => Some(error),
            Self::Backend(error) => Some(error),
            Self::MismatchedTenant => None,
        }
    }
}

/// Look up a tenant inside the registry's own authorized central scope.
/// A successful lookup establishes identity and existence only.
pub async fn lookup_tenant<R: TenantRegistry>(
    registry: &BoundRegistry<R>,
    id: &TenantId,
) -> Result<Option<TenantId>, LookupError<R::Error>> {
    let found = within_central(&registry.authority, async { registry.inner.find(id).await })
        .await
        .map_err(LookupError::Scope)?
        .map_err(LookupError::Backend)?;

    match found {
        Some(ref found_id) if found_id != id => Err(LookupError::MismatchedTenant),
        _ => Ok(found),
    }
}
