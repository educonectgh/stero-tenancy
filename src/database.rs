//! Scoped access to explicitly owned databases through Laravel Rust.

#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "postgres")]
mod shared_postgres;
#[cfg(feature = "postgres")]
mod shared_schema;
#[cfg(feature = "postgres")]
pub use shared_postgres::{SharedPostgresConnection, SharedPostgresDatabases};
#[cfg(feature = "postgres")]
pub use shared_schema::{SharedSchema, SharedTable};

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    io::{Error, ErrorKind},
    path::PathBuf,
    sync::Arc,
};

use laravel::config::database::{ConnectionConfig, Database, Source, SqliteOptions};
use laravel::db::{Connection, DatabaseManager, FromRow, Transaction, Values, col};
use same_file::Handle;

use crate::{
    AuthorityVerifier, ScopeError, TenantId,
    authority::TenantSnapshot,
    current_tenant,
    durable::DurableExecution,
    persistent_registry::{RegistryError, RegistryRevision, SqliteRegistry},
    scope::{current_durable, require_owner, within_tenant},
};

/// An immutable catalog of tenant connections. The native manager is private so
/// all access goes through the scope checks on the catalog and its handles.
/// Ownership is bound to one issuer and lifecycle generation at construction.
pub struct TenantDatabases {
    manager: DatabaseManager,
    names: HashMap<TenantId, String>,
    owners: HashMap<String, TenantSnapshot>,
    fences: HashMap<String, ResourceFence>,
    update_count: UpdateCount,
    #[cfg(feature = "postgres")]
    search_paths: HashMap<String, String>,
}

#[derive(Clone, Copy)]
enum UpdateCount {
    SqliteChanges,
    #[cfg(feature = "postgres")]
    Native,
}

#[derive(Clone)]
struct ResourceFence {
    registry: Arc<SqliteRegistry>,
    revision: RegistryRevision,
}

#[derive(laravel::db::FromRow)]
struct SqliteCheckpoint {
    busy: i64,
}

fn match_durable(fence: Option<&ResourceFence>) -> laravel::Result<Option<Arc<DurableExecution>>> {
    match (fence, current_durable()?) {
        (None, None) => Ok(None),
        (Some(fence), Some(context)) if context.matches(&fence.registry, &fence.revision) => {
            Ok(Some(context))
        }
        _ => Err(ScopeError::Conflict.into()),
    }
}

impl TenantDatabases {
    /// Configure one read-only connection per tenant against existing SQLite files.
    ///
    /// Register distinct files from trusted application configuration. Keep
    /// their paths stable and out of the ordinary Laravel database configuration
    /// for the lifetime of this catalog. IDs must be active in the supplied
    /// verifier; a lifecycle rotation invalidates the old catalog entry.
    pub fn sqlite(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
    ) -> laravel::Result<Self> {
        Self::open_sqlite(authority, databases, true)
    }

    /// Configure one writable connection per tenant against existing SQLite files.
    ///
    /// The trusted configuration and stable path requirements of [`Self::sqlite`]
    /// also apply here. SQLite needs permission to write its journal files.
    pub fn sqlite_writable(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
    ) -> laravel::Result<Self> {
        Self::open_sqlite(authority, databases, false)
    }

    /// Register a read-only durable catalog from trusted central scope.
    /// Each stable file belongs to exactly one tenant across application instances.
    pub async fn sqlite_durable(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
    ) -> laravel::Result<Self> {
        Self::open_durable_sqlite(registry, databases, true).await
    }

    /// Register a writable durable catalog. Old catalog revisions cannot
    /// authorize operations in new executions. Rebuild after rotation.
    pub async fn sqlite_durable_writable(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
    ) -> laravel::Result<Self> {
        Self::open_durable_sqlite(registry, databases, false).await
    }

    /// Checkpoint the file bound to a retired tenant and let SQLite clean up
    /// its sidecars on close. Run from the registry's central scope in an
    /// offline maintenance process with the catalog bound before retirement.
    /// Dedicated SQLite files must remain stable and all other users must be
    /// stopped. The package never deletes database files or sidecars here.
    pub async fn checkpoint_retired_sqlite(
        &self,
        retired: &RegistryRevision,
    ) -> laravel::Result<()> {
        let tenant = retired.tenant_id();
        let name = self.names.get(tenant).ok_or(ScopeError::Conflict)?;
        let fence = self.fences.get(name).ok_or(ScopeError::Conflict)?;
        let attempt =
            fence
                .registry
                .verifier()
                .attempt(crate::audit::Action::Checkpoint, Some(tenant), None);
        attempt.finish(self.checkpoint_retired_file(name, fence, retired).await)
    }

    async fn checkpoint_retired_file(
        &self,
        name: &str,
        fence: &ResourceFence,
        retired: &RegistryRevision,
    ) -> laravel::Result<()> {
        let registry = &fence.registry;
        let _exclusive = registry.lock_stopped_workers()?;
        let tenant = retired.tenant_id();
        let record = registry
            .get(tenant)
            .await?
            .ok_or(RegistryError::StaleRevision)?;
        if record.is_active() || record.revision() != retired {
            return Err(RegistryError::StaleRevision.into());
        }
        if !registry.drain_status(tenant).await?.is_drained() {
            return Err(RegistryError::DrainPending.into());
        }
        let connection = self.manager.connection(name)?;
        let Source::Sqlite(options) = &connection.configuration().source else {
            return Err(ScopeError::Conflict.into());
        };
        if options.in_memory || options.read_only || registry.is_registry_file(&options.filename)? {
            return Err(ScopeError::Conflict.into());
        }
        registry.verifier().require_central()?;
        let checkpoint = connection
            .query("PRAGMA main.wal_checkpoint(TRUNCATE)")
            .select_one_as::<SqliteCheckpoint>()
            .await;
        connection.close().await;
        if !checkpoint?.is_some_and(|result| result.busy == 0) {
            return Err(RegistryError::DrainPending.into());
        }
        Ok(())
    }

    async fn open_durable_sqlite(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
        read_only: bool,
    ) -> laravel::Result<Self> {
        let attempt = registry
            .verifier()
            .attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(Self::try_open_durable_sqlite(registry.clone(), databases, read_only).await)
    }

    async fn try_open_durable_sqlite(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
        read_only: bool,
    ) -> laravel::Result<Self> {
        registry.verifier().require_central()?;
        let databases: Vec<_> = databases.into_iter().collect();
        let mut fences = HashMap::new();
        for (tenant, name, path) in &databases {
            if registry.is_registry_file(path)? {
                return Err(ScopeError::Conflict.into());
            }
            fences.insert(
                name.clone(),
                ResourceFence::current(&registry, tenant).await?,
            );
        }
        registry.verifier().require_central()?;
        let mut catalog = Self::try_open_sqlite(registry.verifier(), databases, read_only)?;
        catalog.fences = fences;
        Ok(catalog)
    }

    fn open_sqlite(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
        read_only: bool,
    ) -> laravel::Result<Self> {
        let attempt = authority.attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(Self::try_open_sqlite(authority, databases, read_only))
    }

    fn try_open_sqlite(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
        read_only: bool,
    ) -> laravel::Result<Self> {
        let mut files = HashSet::new();
        let databases = databases.into_iter().map(|(tenant, name, path)| {
            let path = path.canonicalize()?;
            if !path.metadata()?.is_file() || !files.insert(Handle::from_path(&path)?) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "tenant databases must use distinct SQLite files",
                )
                .into());
            }
            let options = SqliteOptions::new().filename(path).read_only(read_only);
            Ok((tenant, name, ConnectionConfig::sqlite(options)))
        });
        Self::configure_sqlite(authority, databases)
    }

    /// Build independent ephemeral databases under explicit central authority.
    ///
    /// Trusted bootstrap initializes each fresh database before any tenant can
    /// use it. The callback must initialize only the supplied database and
    /// must not attach other databases or keep session state. Each tenant has
    /// one private connection and no shared cache. Rebuild to reset the data.
    /// Use file-backed catalogs when durable admission is required.
    pub async fn sqlite_memory<F>(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = (TenantId, String)>,
        initialize: F,
    ) -> laravel::Result<Self>
    where
        F: for<'a, 'b> AsyncFn(&'a TenantId, &'a mut Transaction<'b>) -> laravel::Result<()>,
    {
        let attempt = authority.attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(Self::initialize_memory(authority, databases, initialize).await)
    }

    async fn initialize_memory<F>(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = (TenantId, String)>,
        initialize: F,
    ) -> laravel::Result<Self>
    where
        F: for<'a, 'b> AsyncFn(&'a TenantId, &'a mut Transaction<'b>) -> laravel::Result<()>,
    {
        authority.require_central()?;
        let catalog = Self::configure_sqlite(
            authority,
            databases.into_iter().map(|(tenant, name)| {
                let mut config = ConnectionConfig::sqlite(SqliteOptions::new().in_memory(true));
                config.max_connections = 1;
                Ok((tenant, name, config))
            }),
        )?;
        for (tenant, name) in &catalog.names {
            authority.require_central()?;
            catalog
                .manager
                .connection(name)?
                .transaction(async |transaction| {
                    initialize(tenant, transaction).await?;
                    authority.require_central()?;
                    Ok(())
                })
                .await?;
        }
        authority.require_central()?;
        Ok(catalog)
    }

    fn configure_sqlite(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = laravel::Result<(TenantId, String, ConnectionConfig)>>,
    ) -> laravel::Result<Self> {
        let mut config = Database::default();
        let mut names = HashMap::new();
        let mut owners = HashMap::new();
        for database in databases {
            let (tenant, name, connection) = database?;
            if name.trim().is_empty() || owners.contains_key(&name) || names.contains_key(&tenant) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "tenant database names and owners must be unique and nonempty",
                )
                .into());
            }
            config.add_connection(&name, connection);
            names.insert(tenant.clone(), name.clone());
            owners.insert(name, authority.snapshot_tenant(&tenant)?);
        }
        Ok(Self {
            manager: DatabaseManager::new(&config, "."),
            names,
            owners,
            fences: HashMap::new(),
            update_count: UpdateCount::SqliteChanges,
            #[cfg(feature = "postgres")]
            search_paths: HashMap::new(),
        })
    }

    /// Select the active tenant's configured connection.
    pub fn current(&self) -> laravel::Result<TenantConnection> {
        let name = self
            .names
            .get(&current_tenant()?)
            .ok_or(ScopeError::Conflict)?;
        self.connection(name)
    }

    /// Select a configured name only if it belongs to the active tenant.
    pub fn connection(&self, name: &str) -> laravel::Result<TenantConnection> {
        current_tenant()?;
        let owner = self.owners.get(name).ok_or(ScopeError::Conflict)?;
        require_owner(owner)?;
        let fence = self.fences.get(name);
        match_durable(fence)?;
        Ok(TenantConnection {
            owner: owner.clone(),
            connection: self.manager.connection(name)?,
            fence: fence.cloned(),
            update_count: self.update_count,
            #[cfg(feature = "postgres")]
            search_path: self.search_paths.get(name).cloned(),
        })
    }
}

impl ResourceFence {
    async fn current(registry: &Arc<SqliteRegistry>, tenant: &TenantId) -> laravel::Result<Self> {
        let record = registry
            .get(tenant)
            .await?
            .filter(|record| record.is_active())
            .ok_or(RegistryError::StaleRevision)?;
        Ok(Self {
            registry: registry.clone(),
            revision: record.revision().clone(),
        })
    }
}

/// A connection handle whose operations require its owner's scope.
#[derive(Clone)]
pub struct TenantConnection {
    owner: TenantSnapshot,
    connection: Connection,
    fence: Option<ResourceFence>,
    update_count: UpdateCount,
    #[cfg(feature = "postgres")]
    search_path: Option<String>,
}

impl TenantConnection {
    async fn protected<T, F: Future<Output = laravel::Result<T>>>(
        &self,
        operation: F,
    ) -> laravel::Result<T> {
        within_tenant(&self.owner, async {
            if let Some(context) = match_durable(self.fence.as_ref())? {
                let lease = context.acquire_operation(&self.owner).await?;
                // Only a positively acknowledged native result is released.
                // On cancellation/error, preserve the durable quarantine.
                let value = operation.await?;
                context.finish_operation(&self.owner, lease).await?;
                Ok(value)
            } else {
                operation.await
            }
        })
        .await?
    }

    /// Read and decode a row by its integer `id` using Laravel's query builder.
    /// The table name is supplied by application code.
    pub async fn find<T: FromRow>(&self, table: &str, id: i64) -> laravel::Result<Option<T>> {
        let read = async {
            self.connection
                .table(table)
                .filter(col("id").eq(id))
                .first::<T>()
                .await
        };
        #[cfg(feature = "postgres")]
        if self.search_path.is_some() {
            return self.transaction(async |_| read.await).await;
        }
        self.protected(read).await
    }

    /// Set one text column on rows matching an integer `id` and return the row count.
    ///
    /// Use trusted table and column names and a table with a unique `id`. The
    /// value is bound as data. Requires a writable catalog. Inside a transaction,
    /// the update runs in a savepoint and commits with the outer transaction.
    pub async fn update_text(
        &self,
        table: &str,
        id: i64,
        column: &str,
        value: &str,
    ) -> laravel::Result<u64> {
        self.transaction(async |connection| {
            let affected = connection
                .connection
                .table(table)
                .filter(col("id").eq(id))
                .update(Values::new().set(column, value))
                .await?;
            match connection.update_count {
                UpdateCount::SqliteChanges if affected != 0 => {
                    // total_changes includes triggers. Read the direct update
                    // count on this same pinned transaction.
                    let count = connection
                        .connection
                        .query("SELECT changes()")
                        .scalar::<i64>()
                        .await?
                        .ok_or(ScopeError::Unavailable)?;
                    Ok(u64::try_from(count)?)
                }
                UpdateCount::SqliteChanges => Ok(0),
                #[cfg(feature = "postgres")]
                UpdateCount::Native => Ok(affected),
            }
        })
        .await
    }

    /// Run guarded operations in a native transaction on this connection.
    ///
    /// The callback receives the same checked handle and may nest a transaction
    /// as a savepoint. Laravel commits on success and rolls back on error.
    ///
    /// Revocation stops subsequent polling/admissions, but cannot undo an
    /// already-dispatched native root commit. An error or cancellation around
    /// finalization is not proof that no write occurred. Do not retry blindly
    /// or reassign a live database. Durable catalogs retain an operation lease
    /// until acknowledged completion or offline reconciliation.
    pub async fn transaction<T, F>(&self, operation: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&Self) -> laravel::Result<T>,
    {
        // Keep nested native transaction futures off the caller's stack.
        let transaction = Box::pin(self.connection.transaction(async |_| {
            #[cfg(feature = "postgres")]
            if let Some(path) = &self.search_path {
                self.connection
                    .query("SELECT pg_catalog.set_config('search_path', $1, true)")
                    .bind(path.as_str())
                    .scalar::<String>()
                    .await?
                    .ok_or(ScopeError::Unavailable)?;
            }
            let value = operation(self).await?;
            // The callback may have invalidated its own incarnation in this
            // very poll. Check again before admitting native commit dispatch.
            require_owner(&self.owner)?;
            Ok(value)
        }));
        self.protected(transaction).await
    }
}
