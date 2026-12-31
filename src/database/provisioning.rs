//! Registration boundary for application-owned structural provisioning.

#[cfg(feature = "sqlite")]
use super::*;
use laravel::db::Driver;
#[cfg(feature = "sqlite")]
use laravel::str::Uuid;

#[cfg(feature = "sqlite")]
use crate::persistent_registry::{DatabaseOperation, Recorded};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    Database,
    PostgresSchema,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub driver: Driver,
    pub isolation: Isolation,
    pub provision: bool,
    pub delete: bool,
}

/// Trusted offline administration for an application-owned mapping. Each
/// implementation validates its complete configuration before registration,
/// preserves allocation identity across processes, and never reuses an
/// allocated physical name. Integrate with a supported Laravel driver.
#[cfg(feature = "sqlite")]
pub trait DatabaseProvisioning: Send + Sync {
    fn validate(&self) -> laravel::Result<Capabilities>;

    /// Both mutations run with the registry's worker lock and writer held.
    /// Use the exact supplied target and settle or report incomplete effects.
    fn provision(
        &self,
        target: &RegistryRevision,
    ) -> impl Future<Output = laravel::Result<()>> + Send;
    fn delete(&self, target: &RegistryRevision)
    -> impl Future<Output = laravel::Result<()>> + Send;

    /// Construct a durable runtime catalog for only the supplied active set.
    fn catalog(
        &self,
        registry: Arc<SqliteRegistry>,
        tenants: &[TenantId],
    ) -> impl Future<Output = laravel::Result<TenantDatabases>> + Send;
}

#[cfg(feature = "sqlite")]
pub struct RegisteredProvisioning<A> {
    registry: Arc<SqliteRegistry>,
    adapter: A,
    tenants: HashSet<TenantId>,
    capabilities: Capabilities,
}

#[cfg(feature = "sqlite")]
impl<A: DatabaseProvisioning> RegisteredProvisioning<A> {
    /// Register an explicitly supplied adapter against the host's configured
    /// engine and identity policy. Existing central authorization still applies.
    pub fn new_configured(
        profile: &crate::provider::TenancyProfile,
        registry: Arc<SqliteRegistry>,
        tenants: impl IntoIterator<Item = TenantId>,
        adapter: A,
    ) -> laravel::Result<Self> {
        let registered = Self::new(registry, tenants, adapter)?;
        profile.require_driver(registered.capabilities.driver)?;
        for id in &registered.tenants {
            if profile.parse_id(id.as_str())? != *id {
                return Err(invalid_configuration());
            }
        }
        Ok(registered)
    }

    pub fn new(
        registry: Arc<SqliteRegistry>,
        tenants: impl IntoIterator<Item = TenantId>,
        adapter: A,
    ) -> laravel::Result<Self> {
        registry.verifier().require_central()?;
        let capabilities = adapter.validate()?;
        let supported_driver = capabilities.driver == Driver::Sqlite
            || (cfg!(feature = "postgres") && capabilities.driver == Driver::Postgres)
            || (cfg!(feature = "mysql")
                && matches!(capabilities.driver, Driver::MySql | Driver::MariaDb));
        let supported_strategy = match capabilities.isolation {
            Isolation::Database => true,
            Isolation::PostgresSchema => capabilities.driver == Driver::Postgres,
        };
        if !supported_driver
            || !supported_strategy
            || !capabilities.provision
            || !capabilities.delete
        {
            return Err(invalid_configuration());
        }
        let mut declared = HashSet::new();
        for tenant in tenants {
            if !declared.insert(tenant) {
                return Err(invalid_configuration());
            }
        }
        if declared.is_empty() {
            return Err(invalid_configuration());
        }
        Ok(Self {
            registry,
            adapter,
            tenants: declared,
            capabilities,
        })
    }

    /// Build a checked catalog for every currently active registered target.
    /// Validate exact identities, observed revisions, engine and isolation
    /// before returning the catalog to the application.
    pub async fn catalog(&self) -> laravel::Result<TenantDatabases> {
        self.registry.verifier().require_central()?;
        let mut active = self
            .registry
            .list()
            .await?
            .into_iter()
            .filter(|record| record.is_active() && self.tenants.contains(record.tenant_id()))
            .collect::<Vec<_>>();
        active.sort_by_cached_key(|record| record.tenant_id().canonical_bytes());
        let tenants = active
            .iter()
            .map(|record| record.tenant_id().clone())
            .collect::<Vec<_>>();
        let catalog = self
            .adapter
            .catalog(self.registry.clone(), &tenants)
            .await?;
        self.registry.verifier().require_central()?;
        if catalog.names.len() != tenants.len() {
            return Err(invalid_configuration());
        }
        for record in active {
            let name = catalog
                .names
                .get(record.tenant_id())
                .ok_or_else(invalid_configuration)?;
            let fence = catalog.fences.get(name).ok_or_else(invalid_configuration)?;
            #[cfg(feature = "postgres")]
            let schema = catalog.search_paths.contains_key(name);
            #[cfg(not(feature = "postgres"))]
            let schema = false;
            if !Arc::ptr_eq(fence.registry.legacy()?, &self.registry)
                || &fence.revision != record.revision()
                || catalog.manager.connection(name)?.driver() != self.capabilities.driver
                || schema != (self.capabilities.isolation == Isolation::PostgresSchema)
            {
                return Err(invalid_configuration());
            }
        }
        Ok(catalog)
    }

    /// Provision one registered allocation with an explicit durable operation ID.
    pub async fn create(
        &self,
        target: &RegistryRevision,
        id: Uuid,
    ) -> laravel::Result<Recorded<()>> {
        self.run(target, id, DatabaseOperation::Create).await
    }

    /// Delete one retired allocation with an explicit durable operation ID.
    pub async fn delete_retired(
        &self,
        target: &RegistryRevision,
        id: Uuid,
    ) -> laravel::Result<Recorded<()>> {
        self.run(target, id, DatabaseOperation::Delete).await
    }

    async fn run(
        &self,
        target: &RegistryRevision,
        id: Uuid,
        operation: DatabaseOperation,
    ) -> laravel::Result<Recorded<()>> {
        self.registry.verifier().require_central()?;
        if !self.tenants.contains(target.tenant_id()) {
            return Err(ScopeError::Conflict.into());
        }
        let create = operation == DatabaseOperation::Create;
        self.registry
            .record_database_operation(
                target,
                id,
                operation,
                self.registry
                    .while_drained(target, create, Some(id), async {
                        if create {
                            self.adapter.provision(target).await
                        } else {
                            self.adapter.delete(target).await
                        }
                    }),
            )
            .await
    }
}

#[cfg(feature = "sqlite")]
fn invalid_configuration() -> laravel::Error {
    Error::new(
        ErrorKind::InvalidInput,
        "invalid structural database manager configuration",
    )
    .into()
}
