//! Durable admission for the optional central SQLite registry.
//!
//! Trusted policy authorizes an observation before creating a single-use
//! grant. Admission occurs on consumption; protected resource operations
//! independently acquire a durable lease.

use std::{future::Future, sync::Arc};

pub mod console;
pub mod execution;

use crate::{
    Authority, CentralGrant, ScopeError, TenantGrant, TenantId, TenantSnapshot,
    persistent_registry::{AdmissionStore, Lease, RegistryError, RegistryRevision, SqliteRegistry},
    run_tenant,
    scope::{current_durable, with_durable_scope, within_tenant},
};

/// Privileged issuer for a durable registry and its matching local authority.
/// Keep this in trusted policy/control-plane code, not ordinary handlers.
///
/// A native identity registry is not an admission backend:
///
/// ```compile_fail
/// use std::sync::Arc;
/// use rust_tenancy_lab::{Authority, durable::DurableAuthority,
///     persistent_registry::native::NativeRegistry};
/// fn invalid(issuer: Authority, registry: Arc<NativeRegistry>) {
///     let _ = DurableAuthority::new(issuer, registry);
/// }
/// ```
pub struct DurableAuthority {
    authority: Authority,
    registry: Arc<SqliteRegistry>,
}

impl DurableAuthority {
    pub(crate) fn registry(&self) -> &Arc<SqliteRegistry> {
        &self.registry
    }

    pub(crate) async fn dispatch_revision(&self) -> laravel::Result<RegistryRevision> {
        let execution = current_durable()?.ok_or(ScopeError::Missing)?;
        if !Arc::ptr_eq(&execution.registry, &self.registry) {
            return Err(ScopeError::Conflict.into());
        }
        execution.verify_current().await?;
        Ok(execution.lease.revision().clone())
    }

    pub(crate) async fn require_settled_execution(&self) -> laravel::Result<()> {
        let execution = current_durable()?.ok_or(ScopeError::Missing)?;
        if !Arc::ptr_eq(&execution.registry, &self.registry) {
            return Err(ScopeError::Conflict.into());
        }
        AdmissionStore::read_for_execution(
            execution.registry.as_ref(),
            &execution.owner,
            &execution.lease,
            true,
        )
        .await?;
        Ok(())
    }

    pub fn new(authority: Authority, registry: Arc<SqliteRegistry>) -> Result<Self, ScopeError> {
        if !authority.verifier().same(registry.verifier()) {
            return Err(ScopeError::Conflict);
        }
        Ok(Self {
            authority,
            registry,
        })
    }

    /// Observe both revisions before making an authorization decision.
    /// The observation is neither a credential nor an admitted lease.
    pub async fn observe(&self, id: &TenantId) -> laravel::Result<DurableCandidate> {
        self.registry.verifier().require_central()?;
        let owner = self.authority.verifier().snapshot_tenant(id)?;
        let record = self
            .registry
            .get(id)
            .await?
            .ok_or(RegistryError::StaleRevision)?;
        if !record.is_active() {
            return Err(RegistryError::StaleRevision.into());
        }
        if record.revision().number() == i64::MAX {
            return Err(RegistryError::RevisionExhausted.into());
        }
        Ok(DurableCandidate {
            registry: self.registry.clone(),
            owner,
            revision: record.revision().clone(),
        })
    }

    /// Revalidate the precise store and revision from an earlier lookup.
    /// Never silently refresh a policy decision onto a different revision.
    pub async fn observe_record(
        &self,
        record: &crate::persistent_registry::RegistryRecord,
    ) -> laravel::Result<DurableCandidate> {
        let candidate = self.observe(record.tenant_id()).await?;
        if candidate.revision() != record.revision() {
            return Err(RegistryError::StaleRevision.into());
        }
        Ok(candidate)
    }

    /// Check the configured key mapping against durable domain ownership.
    /// Application policy must still authorize the returned observation.
    pub async fn observe_domain_model<D: crate::TenantDomain + ?Sized>(
        &self,
        model: &D,
        namespace: Option<&crate::TenantNamespace>,
    ) -> laravel::Result<DurableCandidate> {
        self.registry.verifier().require_central()?;
        let id = crate::tenant_domain_id(model, namespace)?;
        let record = self
            .registry
            .resolve_domain(model.domain())
            .await?
            .ok_or(RegistryError::InvalidDomain)?;
        if record.tenant_id() != &id {
            return Err(RegistryError::DomainConflict.into());
        }
        self.observe_record(&record).await
    }

    /// Trusted policy has authorized the observed identity and revision in
    /// central scope. Never authorize an observation on the basis of ID alone.
    /// Consumption independently validates the durable revision atomically.
    pub fn authorize(&self, candidate: DurableCandidate) -> Result<DurableTenantGrant, ScopeError> {
        self.authorize_candidate(candidate, false)
    }

    /// Authorize this execution and explicitly allow it to read its own
    /// active row through [`SqliteRegistry::read_authorized_tenant`].
    /// The application must authorize both permissions in central scope.
    pub fn authorize_with_registry_read(
        &self,
        candidate: DurableCandidate,
    ) -> Result<DurableTenantGrant, ScopeError> {
        self.authorize_candidate(candidate, true)
    }

    fn authorize_candidate(
        &self,
        candidate: DurableCandidate,
        registry_read: bool,
    ) -> Result<DurableTenantGrant, ScopeError> {
        self.registry.verifier().require_central()?;
        if !Arc::ptr_eq(&self.registry, &candidate.registry) {
            return Err(ScopeError::Conflict);
        }
        let grant = self.authority.grant_tenant(candidate.owner.clone())?;
        Ok(DurableTenantGrant {
            candidate,
            grant,
            registry_read,
            bypass: None,
        })
    }

    pub(crate) fn grant_central(&self) -> Result<CentralGrant, ScopeError> {
        self.authority.grant_central()
    }
}

/// An opaque observation captured before trusted application policy.
pub struct DurableCandidate {
    registry: Arc<SqliteRegistry>,
    owner: TenantSnapshot,
    revision: RegistryRevision,
}

impl DurableCandidate {
    pub fn revision(&self) -> &RegistryRevision {
        &self.revision
    }
}

/// A single-use durable admission candidate with local authorization.
/// There is no public constructor or clone, and consuming it can still deny.
///
/// ```compile_fail
/// use rust_tenancy_lab::{TenantId, durable::run_durable_tenant};
/// let id: TenantId = "tenant-a".parse().unwrap();
/// let _ = run_durable_tenant(id, async { Ok(()) });
/// ```
pub struct DurableTenantGrant {
    candidate: DurableCandidate,
    grant: TenantGrant,
    registry_read: bool,
    bypass: Option<[u8; 32]>,
}

impl DurableTenantGrant {
    /// Attach a one-use maintenance exception to an already authorized request.
    /// Consumed in the transaction that admits this execution.
    pub fn with_maintenance_bypass(mut self, secret: &str) -> Self {
        use sha2::{Digest, Sha256};
        self.bypass = Some(Sha256::digest(secret.as_bytes()).into());
        self
    }
}

/// Consume a trusted grant. A registry transaction validates the observed
/// revision and records an execution lease before polling the handler.
/// Normal return finishes the execution lease, even when the handler returns
/// an error. Operation leases track native effects independently; cancellation
/// or uncertain completion retains leases. No automatic timeout release.
pub async fn run_durable_tenant<T, F>(grant: DurableTenantGrant, operation: F) -> laravel::Result<T>
where
    F: Future<Output = laravel::Result<T>>,
{
    let DurableTenantGrant {
        candidate,
        grant,
        registry_read,
        bypass,
    } = grant;
    let DurableCandidate {
        registry,
        owner,
        revision,
    } = candidate;

    // Keep the nested scope and lease futures off the caller’s stack.
    Box::pin(run_tenant(grant, async move {
        if current_durable()?.is_some() {
            return Err(ScopeError::Conflict.into());
        }
        let lease = AdmissionStore::acquire_execution(registry.as_ref(), &owner, &revision, bypass)
            .await?;
        let context = Arc::new(DurableExecution {
            registry: registry.clone(),
            lease,
            owner: owner.clone(),
            registry_read,
        });
        let output = with_durable_scope(context.clone(), operation).await?;
        // Scope is closed before releasing the execution lease. Descendants
        // retaining an Arc cannot resurrect the closed scope.
        AdmissionStore::finish_lease(registry.as_ref(), &owner, &context.lease).await?;
        output
    }))
    .await?
}

/// Internal authorization context; ordinary business code cannot construct it
/// or extract its lease token, even if it has a registry handle.
pub(crate) struct DurableExecution {
    registry: Arc<SqliteRegistry>,
    lease: Lease,
    owner: TenantSnapshot,
    registry_read: bool,
}

impl DurableExecution {
    pub(crate) async fn resource<T>(
        &self,
        registry: &Arc<SqliteRegistry>,
        work: impl AsyncFnOnce(&RegistryRevision) -> laravel::Result<laravel::Result<T>>,
    ) -> laravel::Result<T> {
        if !Arc::ptr_eq(registry, &self.registry) {
            return Err(ScopeError::Conflict.into());
        }
        within_tenant(&self.owner, async {
            let lease = self.acquire_operation(&self.owner).await?;
            // An outer error leaves the operation's effects unconfirmed.
            let result = work(lease.revision()).await?;
            self.finish_operation(&self.owner, lease).await?;
            result
        })
        .await?
    }

    pub(crate) fn matches(
        &self,
        registry: &Arc<SqliteRegistry>,
        revision: &RegistryRevision,
    ) -> bool {
        Arc::ptr_eq(&self.registry, registry) && self.lease.revision() == revision
    }

    pub(crate) async fn read_registry(
        &self,
        registry: &SqliteRegistry,
    ) -> laravel::Result<crate::persistent_registry::RegistryRecord> {
        if !self.registry_read || !std::ptr::eq(self.registry.as_ref(), registry) {
            return Err(ScopeError::Conflict.into());
        }
        AdmissionStore::read_for_execution(registry, &self.owner, &self.lease, false).await
    }

    pub(crate) async fn verify_current(&self) -> laravel::Result<()> {
        AdmissionStore::read_for_execution(self.registry.as_ref(), &self.owner, &self.lease, false)
            .await?;
        Ok(())
    }

    pub(crate) async fn domains(&self, registry: &SqliteRegistry) -> laravel::Result<Vec<String>> {
        if !std::ptr::eq(self.registry.as_ref(), registry) {
            return Err(ScopeError::Conflict.into());
        }
        registry
            .tenant_transaction(&self.owner, async |tx| {
                registry.active_domains(tx, self.lease.revision()).await
            })
            .await
    }

    pub(crate) async fn acquire_operation(&self, owner: &TenantSnapshot) -> laravel::Result<Lease> {
        AdmissionStore::acquire_operation(self.registry.as_ref(), owner, &self.lease).await
    }

    pub(crate) async fn finish_operation(
        &self,
        owner: &TenantSnapshot,
        lease: Lease,
    ) -> laravel::Result<()> {
        AdmissionStore::finish_lease(self.registry.as_ref(), owner, &lease).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{persistent_registry::TenantMetadata, run_central};
    use std::{cell::Cell, future::poll_fn, task::Poll};

    #[tokio::test]
    async fn pending_resource_cannot_resume_outside_its_execution() -> laravel::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("registry.sqlite");
        let issuer = Authority::new();
        let id = "school-a".parse()?;
        issuer.activate(&id)?;
        let (authority, registry) = run_central(issuer.grant_central()?, async {
            let registry =
                Arc::new(SqliteRegistry::create_sqlite(&issuer.verifier(), &path).await?);
            registry.create(&id, &TenantMetadata::default()).await?;
            Ok::<_, laravel::Error>((
                DurableAuthority::new(issuer.clone(), registry.clone())?,
                registry,
            ))
        })
        .await??;
        let grant = run_central(issuer.grant_central()?, async {
            Ok::<_, laravel::Error>(authority.authorize(authority.observe(&id).await?)?)
        })
        .await??;
        let polls = Cell::new(0);
        let mut resource = Box::pin(async {
            current_durable()?
                .ok_or(ScopeError::Missing)?
                .resource(&registry, async |_| {
                    poll_fn(|_| {
                        polls.set(polls.get() + 1);
                        if polls.get() == 1 {
                            Poll::Pending
                        } else {
                            Poll::Ready(())
                        }
                    })
                    .await;
                    Ok(Ok(()))
                })
                .await
        });
        run_durable_tenant(
            grant,
            poll_fn(|cx| {
                assert!(resource.as_mut().poll(cx).is_pending());
                if polls.get() == 1 {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                }
            }),
        )
        .await?;
        assert!(resource.await.is_err());
        assert_eq!(polls.get(), 1);
        Ok(())
    }
}
