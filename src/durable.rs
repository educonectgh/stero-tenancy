//! Durable admission for legacy SQLite and explicitly selected native V5 stores.
//!
//! Trusted policy authorizes an observation before creating a single-use
//! grant. Admission occurs on consumption; protected resource operations
//! independently acquire a durable lease.

use std::{future::Future, sync::Arc};

pub mod console;
pub mod execution;

#[cfg(feature = "sqlite")]
use crate::persistent_registry::SqliteRegistry;
use crate::{
    Authority, CentralGrant, ScopeError, TenantGrant, TenantId, TenantSnapshot,
    persistent_registry::{
        AdmissionStore, Lease, RegistryError, RegistryRecord, RegistryRevision,
        native::NativeRegistry,
    },
    scope::{
        current_durable, notify_tenant, run_tenant_execution, with_durable_scope, within_tenant,
    },
};

#[derive(Clone)]
pub(crate) enum RegistryHandle {
    #[cfg(feature = "sqlite")]
    Legacy(Arc<SqliteRegistry>),
    Native(Arc<NativeRegistry>),
}

impl RegistryHandle {
    pub(crate) fn verifier(&self) -> laravel::Result<&crate::AuthorityVerifier> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => Ok(store.verifier()),
            Self::Native(store) => store.admission_verifier(),
        }
    }

    #[cfg(feature = "sqlite")]
    pub(crate) fn legacy(&self) -> Result<&Arc<SqliteRegistry>, ScopeError> {
        match self {
            Self::Legacy(store) => Ok(store),
            Self::Native(_) => Err(ScopeError::Conflict),
        }
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            #[cfg(feature = "sqlite")]
            (Self::Legacy(a), Self::Legacy(b)) => Arc::ptr_eq(a, b),
            (Self::Native(a), Self::Native(b)) => Arc::ptr_eq(a, b),
            #[cfg(feature = "sqlite")]
            _ => false,
        }
    }

    pub(crate) fn store_id(&self) -> &str {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => store.store_id(),
            Self::Native(store) => store.store_id(),
        }
    }

    pub(crate) async fn list(&self) -> laravel::Result<Vec<RegistryRecord>> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => store.list().await,
            Self::Native(store) => store.list().await,
        }
    }

    pub(crate) async fn get(&self, id: &TenantId) -> laravel::Result<Option<RegistryRecord>> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => store.get(id).await,
            Self::Native(store) => store.get(id).await,
        }
    }

    pub(crate) async fn resolve_domain(
        &self,
        host: &str,
    ) -> laravel::Result<Option<RegistryRecord>> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => store.resolve_domain(host).await,
            Self::Native(store) => store.resolve_domain(host).await,
        }
    }

    pub(crate) async fn domains(
        &self,
        revision: &RegistryRevision,
    ) -> laravel::Result<Vec<String>> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => store.domains(revision).await,
            Self::Native(store) => store.domains(revision).await,
        }
    }

    pub(crate) async fn verify_current(&self, revision: &RegistryRevision) -> laravel::Result<()> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => store.verify_current(revision).await,
            Self::Native(store) => store.verify_current(revision).await,
        }
    }

    pub(crate) async fn set_maintenance(
        &self,
        revision: &RegistryRevision,
        on: bool,
    ) -> laravel::Result<RegistryRecord> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => store.set_maintenance(revision, on).await,
            Self::Native(store) => store.set_maintenance(revision, on).await,
        }
    }

    pub(crate) async fn active(&self, id: &TenantId) -> laravel::Result<RegistryRecord> {
        self.get(id)
            .await?
            .filter(RegistryRecord::is_active)
            .ok_or_else(|| RegistryError::StaleRevision.into())
    }

    async fn finish(&self, owner: &TenantSnapshot, lease: &Lease) -> laravel::Result<()> {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Legacy(store) => AdmissionStore::finish_lease(store.as_ref(), owner, lease).await,
            Self::Native(store) => AdmissionStore::finish_lease(store.as_ref(), owner, lease).await,
        }
    }
}

/// Trusted application manager for an enrolled store. Keep it out of tenant handlers.
/// Never bind a staging copy of an authoritative registry.
/// The host must enforce exclusive ownership and authorize each candidate.
/// Uncertain leases remain quarantined. No remote release is available.
#[derive(Clone)]
pub struct NativeAdmission {
    authority: Authority,
    registry: Arc<NativeRegistry>,
}

impl NativeAdmission {
    pub(crate) fn new(
        authority: Authority,
        registry: Arc<NativeRegistry>,
    ) -> laravel::Result<Self> {
        let verifier = registry.admission_verifier()?;
        verifier.require_central()?;
        if !authority.verifier().same(verifier) {
            return Err(ScopeError::Conflict.into());
        }
        registry.register_worker()?;
        Ok(Self {
            authority,
            registry,
        })
    }

    pub(crate) fn runtime(&self) -> DurableAuthority {
        DurableAuthority {
            authority: self.authority.clone(),
            registry: RegistryHandle::Native(self.registry.clone()),
        }
    }

    /// Capture both revisions before the host makes its policy decision.
    pub async fn observe(&self, id: &TenantId) -> laravel::Result<DurableCandidate> {
        self.runtime().observe(id).await
    }

    /// Trusted central policy must authorize the exact observed revision.
    pub fn authorize(&self, candidate: DurableCandidate) -> Result<DurableTenantGrant, ScopeError> {
        self.runtime().authorize(candidate)
    }

    /// Trusted management access. Individual operations still require central scope.
    pub fn registry(&self) -> &Arc<NativeRegistry> {
        &self.registry
    }

    /// Execute an authorized operator action without exposing the issuer to the container.
    pub async fn central<T>(
        &self,
        action: impl Future<Output = laravel::Result<T>>,
    ) -> laravel::Result<T> {
        crate::run_central(self.authority.grant_central()?, action).await?
    }

    /// Register a newly published identity locally. This grants no access.
    pub async fn refresh(&self, id: &TenantId) -> laravel::Result<()> {
        self.authority.verifier().require_central()?;
        self.runtime().registry().active(id).await?;
        if self.authority.verifier().snapshot_tenant(id).is_err() {
            self.authority.activate(id)?;
        }
        Ok(())
    }

    pub(crate) fn issuer(&self) -> &Authority {
        &self.authority
    }
}

/// Privileged issuer for a durable registry and its matching local authority.
/// Keep this in trusted policy/control-plane code, not ordinary handlers.
///
/// The legacy constructor cannot silently opt into native admission.
///
/// ```compile_fail
/// use std::sync::Arc;
/// use stero_tenancy::{Authority, durable::DurableAuthority,
///     persistent_registry::native::NativeRegistry};
/// fn invalid(issuer: Authority, registry: Arc<NativeRegistry>) {
///     let _ = DurableAuthority::new(issuer, registry);
/// }
/// ```
pub struct DurableAuthority {
    authority: Authority,
    registry: RegistryHandle,
}

impl DurableAuthority {
    pub(crate) fn registry(&self) -> &RegistryHandle {
        &self.registry
    }

    pub(crate) async fn dispatch_revision(&self) -> laravel::Result<RegistryRevision> {
        let execution = current_durable()?.ok_or(ScopeError::Missing)?;
        if !execution.registry.same(&self.registry) {
            return Err(ScopeError::Conflict.into());
        }
        execution.verify_current().await?;
        Ok(execution.lease.revision().clone())
    }

    pub(crate) async fn require_settled_execution(&self) -> laravel::Result<()> {
        let execution = current_durable()?.ok_or(ScopeError::Missing)?;
        if !execution.registry.same(&self.registry) {
            return Err(ScopeError::Conflict.into());
        }
        execution.verify(true).await
    }

    #[cfg(feature = "sqlite")]
    pub fn new(authority: Authority, registry: Arc<SqliteRegistry>) -> Result<Self, ScopeError> {
        if !authority.verifier().same(registry.verifier()) {
            return Err(ScopeError::Conflict);
        }
        Ok(Self {
            authority,
            registry: RegistryHandle::Legacy(registry),
        })
    }

    /// Observe both revisions before making an authorization decision.
    /// The observation is neither a credential nor an admitted lease.
    pub async fn observe(&self, id: &TenantId) -> laravel::Result<DurableCandidate> {
        DurableCandidate::observe(&self.authority, self.registry.clone(), id).await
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
        self.registry.verifier()?.require_central()?;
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
        self.authorize_candidate(
            candidate,
            #[cfg(feature = "sqlite")]
            false,
        )
    }

    /// Authorize this execution and explicitly allow it to read its own
    /// active row in the legacy SQLite registry.
    /// The application must authorize both permissions in central scope.
    /// Read the row through [`SqliteRegistry::read_authorized_tenant`].
    #[cfg(feature = "sqlite")]
    pub fn authorize_with_registry_read(
        &self,
        candidate: DurableCandidate,
    ) -> Result<DurableTenantGrant, ScopeError> {
        self.authorize_candidate(candidate, true)
    }

    fn authorize_candidate(
        &self,
        candidate: DurableCandidate,
        #[cfg(feature = "sqlite")] registry_read: bool,
    ) -> Result<DurableTenantGrant, ScopeError> {
        candidate.authorize(
            &self.authority,
            &self.registry,
            #[cfg(feature = "sqlite")]
            registry_read,
        )
    }

    pub(crate) fn grant_central(&self) -> Result<CentralGrant, ScopeError> {
        self.authority.grant_central()
    }
}

/// An opaque observation captured before trusted application policy.
pub struct DurableCandidate {
    registry: RegistryHandle,
    owner: TenantSnapshot,
    revision: RegistryRevision,
}

impl DurableCandidate {
    async fn observe(
        authority: &Authority,
        registry: RegistryHandle,
        id: &TenantId,
    ) -> laravel::Result<Self> {
        let verifier = authority.verifier();
        verifier.require_central()?;
        let owner = verifier.snapshot_tenant(id)?;
        let record = registry.active(id).await?;
        if record.revision().number() == i64::MAX {
            return Err(RegistryError::RevisionExhausted.into());
        }
        Ok(Self {
            registry,
            owner,
            revision: record.revision().clone(),
        })
    }

    fn authorize(
        self,
        authority: &Authority,
        registry: &RegistryHandle,
        #[cfg(feature = "sqlite")] registry_read: bool,
    ) -> Result<DurableTenantGrant, ScopeError> {
        authority.verifier().require_central()?;
        if !registry.same(&self.registry) {
            return Err(ScopeError::Conflict);
        }
        let grant = authority.grant_tenant(self.owner.clone())?;
        Ok(DurableTenantGrant {
            candidate: self,
            grant,
            #[cfg(feature = "sqlite")]
            registry_read,
            bypass: None,
        })
    }

    pub fn revision(&self) -> &RegistryRevision {
        &self.revision
    }
}

/// A single-use durable admission candidate with local authorization.
/// There is no public constructor or clone, and consuming it can still deny.
///
/// ```compile_fail
/// use stero_tenancy::{TenantId, durable::run_durable_tenant};
/// let id: TenantId = "tenant-a".parse().unwrap();
/// let _ = run_durable_tenant(id, async { Ok(()) });
/// ```
pub struct DurableTenantGrant {
    candidate: DurableCandidate,
    grant: TenantGrant,
    #[cfg(feature = "sqlite")]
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
        #[cfg(feature = "sqlite")]
        registry_read,
        bypass,
    } = grant;
    let DurableCandidate {
        registry,
        owner,
        revision,
    } = candidate;

    // Keep the nested scope and lease futures off the caller’s stack.
    Box::pin(run_tenant_execution(grant, async move {
        if current_durable()?.is_some() {
            return Err(ScopeError::Conflict.into());
        }
        let lease = match &registry {
            #[cfg(feature = "sqlite")]
            RegistryHandle::Legacy(store) => {
                AdmissionStore::acquire_execution(store.as_ref(), &owner, &revision, bypass).await?
            }
            RegistryHandle::Native(store) => {
                AdmissionStore::acquire_execution(store.as_ref(), &owner, &revision, bypass).await?
            }
        };
        let context = Arc::new(DurableExecution {
            registry: registry.clone(),
            lease,
            owner: owner.clone(),
            #[cfg(feature = "sqlite")]
            registry_read,
        });
        let output = with_durable_scope(context.clone(), notify_tenant(operation)).await?;
        // Scope is closed before releasing the execution lease. Descendants
        // retaining an Arc cannot resurrect the closed scope.
        registry.finish(&owner, &context.lease).await?;
        output?
    }))
    .await?
}

/// Internal authorization context; ordinary business code cannot construct it
/// or extract its lease token, even if it has a registry handle.
pub(crate) struct DurableExecution {
    registry: RegistryHandle,
    lease: Lease,
    owner: TenantSnapshot,
    #[cfg(feature = "sqlite")]
    registry_read: bool,
}

impl DurableExecution {
    pub(crate) async fn resource<T>(
        &self,
        registry: &RegistryHandle,
        work: impl AsyncFnOnce(&RegistryRevision) -> laravel::Result<laravel::Result<T>>,
    ) -> laravel::Result<T> {
        if !self.registry.same(registry) {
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

    pub(crate) fn matches(&self, registry: &RegistryHandle, revision: &RegistryRevision) -> bool {
        self.registry.same(registry) && self.lease.revision() == revision
    }

    #[cfg(feature = "sqlite")]
    pub(crate) async fn read_registry(
        &self,
        registry: &SqliteRegistry,
    ) -> laravel::Result<crate::persistent_registry::RegistryRecord> {
        if !self.registry_read || !std::ptr::eq(self.registry.legacy()?.as_ref(), registry) {
            return Err(ScopeError::Conflict.into());
        }
        AdmissionStore::read_for_execution(registry, &self.owner, &self.lease, false).await
    }

    pub(crate) async fn verify_current(&self) -> laravel::Result<()> {
        self.verify(false).await
    }

    async fn verify(&self, settled: bool) -> laravel::Result<()> {
        match &self.registry {
            #[cfg(feature = "sqlite")]
            RegistryHandle::Legacy(store) => {
                store
                    .read_for_execution(&self.owner, &self.lease, settled)
                    .await?
            }
            RegistryHandle::Native(store) => {
                store
                    .read_for_execution(&self.owner, &self.lease, settled)
                    .await?
            }
        };
        Ok(())
    }

    pub(crate) async fn native_domains(
        &self,
        registry: &NativeRegistry,
    ) -> laravel::Result<Vec<String>> {
        if !matches!(&self.registry, RegistryHandle::Native(store) if std::ptr::eq(store.as_ref(), registry))
        {
            return Err(ScopeError::Conflict.into());
        }
        registry.execution_domains(&self.owner, &self.lease).await
    }

    #[cfg(feature = "sqlite")]
    pub(crate) async fn domains(&self, registry: &SqliteRegistry) -> laravel::Result<Vec<String>> {
        if !std::ptr::eq(self.registry.legacy()?.as_ref(), registry) {
            return Err(ScopeError::Conflict.into());
        }
        registry
            .tenant_transaction(&self.owner, async |tx| {
                registry.active_domains(tx, self.lease.revision()).await
            })
            .await
    }

    pub(crate) async fn acquire_operation(&self, owner: &TenantSnapshot) -> laravel::Result<Lease> {
        match &self.registry {
            #[cfg(feature = "sqlite")]
            RegistryHandle::Legacy(store) => {
                AdmissionStore::acquire_operation(store.as_ref(), owner, &self.lease).await
            }
            RegistryHandle::Native(store) => {
                AdmissionStore::acquire_operation(store.as_ref(), owner, &self.lease).await
            }
        }
    }

    pub(crate) async fn finish_operation(
        &self,
        owner: &TenantSnapshot,
        lease: Lease,
    ) -> laravel::Result<()> {
        self.registry.finish(owner, &lease).await
    }
}

#[cfg(all(test, feature = "sqlite"))]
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
                .resource(&RegistryHandle::Legacy(registry.clone()), async |_| {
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
