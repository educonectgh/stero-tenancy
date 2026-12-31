//! Common central persistence contract, deliberately separate from admission.
//!
//! Implementations retain their own authority checks, transaction boundaries,
//! store identities and error handling. No implementation can be supplied by
//! an application to bypass the package's durable admission invariants.

use std::future::Future;

#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use crate::TenantSnapshot;
use crate::{TenantId, TenantNamespace, TenantRegistry};

#[cfg(feature = "sqlite")]
use super::SqliteRegistry;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use super::{Lease, native::NativeRegistry};
use super::{RegistryRecord, RegistryRevision, TenantIdGenerator, TenantMetadata};

mod sealed {
    pub trait Sealed {}

    #[cfg(feature = "sqlite")]
    impl Sealed for super::SqliteRegistry {}

    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    impl Sealed for super::NativeRegistry {}
}

/// The package's central identity and domain storage contract.
///
/// All operations require the selected store's matching central authority.
/// A record or successful freshness check is an observation, not permission
/// to admit tenant work. Native V2 admission primitives are experimental
/// and not wired into protected runtime execution. This contract neither
/// selects nor opens a store, migrates data, nor supplies a fallback.
/// Bootstrap chooses one store.
///
/// Applications can continue to implement the separate [`TenantRegistry`]
/// lookup contract; this sealed extension denotes package-managed persistence.
/// Generic functions can use this bound without selecting a database driver.
///
/// ```
/// use stero_tenancy::persistent_registry::CentralRegistry;
/// use stero_tenancy::persistent_registry::RegistryRecord;
///
/// async fn allocations<R: CentralRegistry>(registry: &R) -> laravel::Result<Vec<RegistryRecord>> {
///     registry.list().await
/// }
/// ```
pub trait CentralRegistry: sealed::Sealed + TenantRegistry<Error = laravel::Error> {
    /// Return an allocation, including retired tombstones.
    fn get(
        &self,
        id: &TenantId,
    ) -> impl Future<Output = laravel::Result<Option<RegistryRecord>>> + Send;

    /// List allocations in canonical identity order, including tombstones.
    fn list(&self) -> impl Future<Output = laravel::Result<Vec<RegistryRecord>>> + Send;

    /// A point-in-time active revision check, not an admission lease.
    fn verify_current(
        &self,
        expected: &RegistryRevision,
    ) -> impl Future<Output = laravel::Result<()>> + Send;

    /// Allocate the supplied canonical key; never replace a tombstone.
    fn create(
        &self,
        id: &TenantId,
        metadata: &TenantMetadata,
    ) -> impl Future<Output = laravel::Result<RegistryRecord>> + Send;

    /// Retry only a definite identity collision, within the configured bound.
    fn create_generated<G: TenantIdGenerator>(
        &self,
        generator: &G,
        namespace: Option<&TenantNamespace>,
        metadata: &TenantMetadata,
        attempts: u8,
    ) -> impl Future<Output = laravel::Result<RegistryRecord>> + Send;

    /// Mutations compare the exact store and active revision, not just the ID.
    fn replace_metadata(
        &self,
        expected: &RegistryRevision,
        metadata: &TenantMetadata,
    ) -> impl Future<Output = laravel::Result<RegistryRecord>> + Send;

    fn rotate(
        &self,
        expected: &RegistryRevision,
    ) -> impl Future<Output = laravel::Result<RegistryRecord>> + Send;

    /// Retain the allocation and invalidate its revision/domain ownership.
    fn retire(
        &self,
        expected: &RegistryRevision,
    ) -> impl Future<Output = laravel::Result<RegistryRecord>> + Send;

    /// Primary domain first, then normalized aliases in canonical order.
    fn domains(
        &self,
        expected: &RegistryRevision,
    ) -> impl Future<Output = laravel::Result<Vec<String>>> + Send;

    /// Replace ownership atomically, including revision rotation on a no-op.
    fn replace_domains(
        &self,
        expected: &RegistryRevision,
        hosts: &[&str],
    ) -> impl Future<Output = laravel::Result<RegistryRecord>> + Send;

    fn resolve_domain(
        &self,
        host: &str,
    ) -> impl Future<Output = laravel::Result<Option<RegistryRecord>>> + Send;

    /// Atomically transfer ownership and rotate both active revisions.
    fn transfer_domain(
        &self,
        host: &str,
        source: &RegistryRevision,
        target: &RegistryRevision,
    ) -> impl Future<Output = laravel::Result<(RegistryRecord, RegistryRecord)>> + Send;
}

// These adapters delegate to the actual existing transactional entry points.
// Keeping the explicit type in each call avoids accidental recursive dispatch.
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
macro_rules! central_adapter {
    ($store:ident) => {
        impl CentralRegistry for $store {
            async fn get(&self, id: &TenantId) -> laravel::Result<Option<RegistryRecord>> {
                $store::get(self, id).await
            }

            async fn list(&self) -> laravel::Result<Vec<RegistryRecord>> {
                $store::list(self).await
            }

            async fn verify_current(&self, expected: &RegistryRevision) -> laravel::Result<()> {
                $store::verify_current(self, expected).await
            }

            async fn create(
                &self,
                id: &TenantId,
                metadata: &TenantMetadata,
            ) -> laravel::Result<RegistryRecord> {
                $store::create(self, id, metadata).await
            }

            async fn create_generated<G: TenantIdGenerator>(
                &self,
                generator: &G,
                namespace: Option<&TenantNamespace>,
                metadata: &TenantMetadata,
                attempts: u8,
            ) -> laravel::Result<RegistryRecord> {
                $store::create_generated(self, generator, namespace, metadata, attempts).await
            }

            async fn replace_metadata(
                &self,
                expected: &RegistryRevision,
                metadata: &TenantMetadata,
            ) -> laravel::Result<RegistryRecord> {
                $store::replace_metadata(self, expected, metadata).await
            }

            async fn rotate(&self, expected: &RegistryRevision) -> laravel::Result<RegistryRecord> {
                $store::rotate(self, expected).await
            }

            async fn retire(&self, expected: &RegistryRevision) -> laravel::Result<RegistryRecord> {
                $store::retire(self, expected).await
            }

            async fn domains(&self, expected: &RegistryRevision) -> laravel::Result<Vec<String>> {
                $store::domains(self, expected).await
            }

            async fn replace_domains(
                &self,
                expected: &RegistryRevision,
                hosts: &[&str],
            ) -> laravel::Result<RegistryRecord> {
                $store::replace_domains(self, expected, hosts).await
            }

            async fn resolve_domain(&self, host: &str) -> laravel::Result<Option<RegistryRecord>> {
                $store::resolve_domain(self, host).await
            }

            async fn transfer_domain(
                &self,
                host: &str,
                source: &RegistryRevision,
                target: &RegistryRevision,
            ) -> laravel::Result<(RegistryRecord, RegistryRecord)> {
                $store::transfer_domain(self, host, source, target).await
            }
        }
    };
}

#[cfg(feature = "sqlite")]
central_adapter!(SqliteRegistry);
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
central_adapter!(NativeRegistry);

/// Internal admission capability: a backend must implement real atomic lease
/// admission, verification and settlement before it can be used by protected
/// execution. The lease type remains private and opaque. There is intentionally
/// no default implementation, disabled-feature success, or native fallback.
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub(crate) trait AdmissionStore: CentralRegistry {
    fn acquire_execution(
        &self,
        owner: &TenantSnapshot,
        revision: &RegistryRevision,
        bypass: Option<[u8; 32]>,
    ) -> impl Future<Output = laravel::Result<Lease>> + Send;

    fn acquire_operation(
        &self,
        owner: &TenantSnapshot,
        execution: &Lease,
    ) -> impl Future<Output = laravel::Result<Lease>> + Send;

    fn read_for_execution(
        &self,
        owner: &TenantSnapshot,
        lease: &Lease,
        settled: bool,
    ) -> impl Future<Output = laravel::Result<RegistryRecord>> + Send;

    /// Only acknowledge an explicitly admitted, definitely completed lease.
    /// An uncertain operation must stay quarantined rather than expire.
    fn finish_lease(
        &self,
        owner: &TenantSnapshot,
        lease: &Lease,
    ) -> impl Future<Output = laravel::Result<()>> + Send;
}

#[cfg(feature = "sqlite")]
impl AdmissionStore for SqliteRegistry {
    async fn acquire_execution(
        &self,
        owner: &TenantSnapshot,
        revision: &RegistryRevision,
        bypass: Option<[u8; 32]>,
    ) -> laravel::Result<Lease> {
        SqliteRegistry::acquire_execution(self, owner, revision, bypass).await
    }

    async fn acquire_operation(
        &self,
        owner: &TenantSnapshot,
        execution: &Lease,
    ) -> laravel::Result<Lease> {
        SqliteRegistry::acquire_operation(self, owner, execution).await
    }

    async fn read_for_execution(
        &self,
        owner: &TenantSnapshot,
        lease: &Lease,
        settled: bool,
    ) -> laravel::Result<RegistryRecord> {
        SqliteRegistry::read_for_execution(self, owner, lease, settled).await
    }

    async fn finish_lease(&self, owner: &TenantSnapshot, lease: &Lease) -> laravel::Result<()> {
        SqliteRegistry::finish_lease(self, owner, lease).await
    }
}
