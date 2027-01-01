//! Scoped access to explicitly owned databases through Laravel Rust.

pub mod maintenance;
mod model;
mod projection;
mod search;
pub use search::SearchIndex;
pub mod provisioning;
pub use model::LoadedModel;
#[cfg(feature = "mysql")]
mod mysql;
#[cfg(feature = "mysql")]
mod mysql_provisioning;
#[cfg(feature = "mysql")]
pub use mysql_provisioning::{MySqlProvisioner, MySqlProvisioningError};
#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "postgres")]
mod postgres_provisioning;
#[cfg(feature = "postgres")]
pub use postgres_provisioning::{PostgresProvisioner, ProvisioningError};
#[cfg(any(feature = "mysql", feature = "postgres"))]
mod server;
#[cfg(feature = "mysql")]
pub use mysql::MySqlFlavor;
#[cfg(any(feature = "mysql", feature = "postgres"))]
pub use server::{NativeServer, ReadEndpoint, ServerAllocation, ServerPoolLimits};
#[cfg(feature = "postgres")]
mod shared_postgres;
#[cfg(feature = "postgres")]
mod shared_schema;
#[cfg(feature = "postgres")]
pub use shared_postgres::{SharedPostgresConnection, SharedPostgresDatabases};
#[cfg(feature = "postgres")]
pub use shared_schema::{SharedSchema, SharedTable};

/// PostgreSQL provisioner bound to the native registry, even when SQLite is enabled.
#[cfg(feature = "postgres")]
pub type NativePostgresProvisioner = PostgresProvisioner<NativeRegistry>;

/// MySQL or MariaDB provisioner bound to the native registry, even when SQLite is enabled.
#[cfg(feature = "mysql")]
pub type NativeMySqlProvisioner = MySqlProvisioner<NativeRegistry>;

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    io::{Error, ErrorKind},
    sync::Arc,
};

#[cfg(feature = "sqlite")]
use laravel::config::database::SqliteOptions;
use laravel::config::database::{ConnectionConfig, Database, Source};
use laravel::db::{Connection, DatabaseManager, FromRow, Transaction, Value, Values, col};
#[cfg(feature = "sqlite")]
use same_file::Handle;
#[cfg(feature = "sqlite")]
use std::path::PathBuf;

use crate::{
    AuthorityVerifier, ScopeError, TenantId,
    authority::TenantSnapshot,
    current_tenant,
    durable::{DurableExecution, NativeAdmission, RegistryHandle},
    persistent_registry::RegistryRevision,
    scope::{current_durable, require_owner, within_tenant},
};

#[cfg(any(feature = "sqlite", feature = "mysql"))]
use crate::persistent_registry::RegistryError;
#[cfg(feature = "sqlite")]
use crate::persistent_registry::SqliteRegistry;
#[cfg(any(feature = "mysql", feature = "postgres"))]
use crate::persistent_registry::native::NativeRegistry;

/// An immutable catalog of tenant connections. The native manager is private so
/// all access goes through the scope checks on the catalog and its handles.
/// Ownership is bound to one issuer and lifecycle generation at construction.
pub struct TenantDatabases {
    manager: DatabaseManager,
    names: HashMap<TenantId, String>,
    owners: HashMap<String, TenantSnapshot>,
    fences: HashMap<String, ResourceFence>,
    #[cfg(feature = "sqlite")]
    sqlite_files: HashMap<String, Arc<SqliteFile>>,
    readers: HashMap<String, Connection>,
    update_count: UpdateCount,
    #[cfg(feature = "postgres")]
    search_paths: HashMap<String, String>,
}

#[derive(Clone, Copy)]
enum UpdateCount {
    #[cfg(feature = "sqlite")]
    SqliteChanges,
    #[cfg(any(feature = "mysql", feature = "postgres"))]
    Native,
}

#[derive(Clone)]
struct ResourceFence {
    registry: RegistryHandle,
    revision: RegistryRevision,
}

#[cfg(feature = "sqlite")]
struct SqliteFile {
    path: PathBuf,
    identity: Arc<Handle>,
}

#[cfg(feature = "sqlite")]
impl SqliteFile {
    fn verify(&self) -> laravel::Result<()> {
        if Handle::from_path(&self.path).is_ok_and(|current| &current == self.identity.as_ref()) {
            Ok(())
        } else {
            Err(ScopeError::Conflict.into())
        }
    }
}

#[cfg(feature = "sqlite")]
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
    #[cfg(feature = "sqlite")]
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
    #[cfg(feature = "sqlite")]
    pub fn sqlite_writable(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
    ) -> laravel::Result<Self> {
        Self::open_sqlite(authority, databases, false)
    }

    /// Register a read-only durable catalog from trusted central scope.
    /// Each stable file belongs to exactly one tenant across application instances.
    #[cfg(feature = "sqlite")]
    pub async fn sqlite_durable(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
    ) -> laravel::Result<Self> {
        Self::open_durable_sqlite(RegistryHandle::Legacy(registry), databases, true).await
    }

    /// Register a writable durable catalog. Old catalog revisions cannot
    /// authorize operations in new executions. Rebuild after rotation.
    #[cfg(feature = "sqlite")]
    pub async fn sqlite_durable_writable(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
    ) -> laravel::Result<Self> {
        Self::open_durable_sqlite(RegistryHandle::Legacy(registry), databases, false).await
    }

    /// Bind existing dedicated writable SQLite files to an experimental V5
    /// central admission handle. Keep paths and ownership stable. No legacy
    /// provisioning, maintenance, checkpoint or recovery is available here.
    #[cfg(feature = "sqlite")]
    pub async fn sqlite_native_writable(
        admission: &NativeAdmission,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
    ) -> laravel::Result<Self> {
        Self::open_durable_sqlite(
            RegistryHandle::Native(admission.registry().clone()),
            databases,
            false,
        )
        .await
    }

    /// Read-only variant of [Self::sqlite_native_writable].
    #[cfg(feature = "sqlite")]
    pub async fn sqlite_native(
        admission: &NativeAdmission,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
    ) -> laravel::Result<Self> {
        Self::open_durable_sqlite(
            RegistryHandle::Native(admission.registry().clone()),
            databases,
            true,
        )
        .await
    }

    /// Checkpoint the file bound to a retired tenant and let SQLite clean up
    /// its sidecars on close. Run from the registry's central scope in an
    /// offline maintenance process with the catalog bound before retirement.
    /// Dedicated SQLite files must remain stable and all other users must be
    /// stopped. The package never deletes database files or sidecars here.
    #[cfg(feature = "sqlite")]
    pub async fn checkpoint_retired_sqlite(
        &self,
        retired: &RegistryRevision,
    ) -> laravel::Result<()> {
        let tenant = retired.tenant_id();
        let name = self.names.get(tenant).ok_or(ScopeError::Conflict)?;
        let fence = self.fences.get(name).ok_or(ScopeError::Conflict)?;
        let attempt = fence.registry.legacy()?.verifier().attempt(
            crate::audit::Action::Checkpoint,
            Some(tenant),
            None,
        );
        attempt.finish(self.checkpoint_retired_file(name, fence, retired).await)
    }

    #[cfg(feature = "sqlite")]
    async fn checkpoint_retired_file(
        &self,
        name: &str,
        fence: &ResourceFence,
        retired: &RegistryRevision,
    ) -> laravel::Result<()> {
        let registry = fence.registry.legacy()?;
        let _exclusive = registry.lock_stopped_workers()?;
        self.verify_owned_file(name)?;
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
        let connection = self.manager.connect(connection.configuration().clone())?;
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

    #[cfg(feature = "sqlite")]
    async fn open_durable_sqlite(
        registry: RegistryHandle,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
        read_only: bool,
    ) -> laravel::Result<Self> {
        let verifier = registry.verifier()?;
        let attempt = verifier.attempt(crate::audit::Action::Catalog, None, None);
        attempt
            .finish(Self::try_open_durable_sqlite(&registry, verifier, databases, read_only).await)
    }

    #[cfg(feature = "sqlite")]
    async fn try_open_durable_sqlite(
        registry: &RegistryHandle,
        verifier: &AuthorityVerifier,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
        read_only: bool,
    ) -> laravel::Result<Self> {
        verifier.require_central()?;
        let databases: Vec<_> = databases.into_iter().collect();
        let mut fences = HashMap::new();
        for (tenant, name, path) in &databases {
            let central = match registry {
                RegistryHandle::Legacy(store) => store.is_registry_file(path)?,
                RegistryHandle::Native(store) => store.is_registry_file(path)?,
            };
            if central {
                return Err(ScopeError::Conflict.into());
            }
            fences.insert(
                name.clone(),
                ResourceFence::current(registry, tenant).await?,
            );
        }
        verifier.require_central()?;
        let mut catalog = Self::try_open_sqlite(verifier, databases, read_only)?;
        catalog.fences = fences;
        catalog.with_runtime_guards()
    }

    #[cfg(feature = "sqlite")]
    fn open_sqlite(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
        read_only: bool,
    ) -> laravel::Result<Self> {
        let attempt = authority.attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(
            Self::try_open_sqlite(authority, databases, read_only)
                .and_then(Self::with_runtime_guards),
        )
    }

    #[cfg(feature = "sqlite")]
    fn try_open_sqlite(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
        read_only: bool,
    ) -> laravel::Result<Self> {
        let databases = databases.into_iter().map(|(tenant, name, path)| {
            let path = path.canonicalize()?;
            if !path.metadata()?.is_file() {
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
    #[cfg(feature = "sqlite")]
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

    #[cfg(feature = "sqlite")]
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
                // Replacing the one physical connection would replace the database.
                config.idle_timeout = None;
                config.max_lifetime = None;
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
        catalog.with_runtime_guards()
    }

    fn with_runtime_guards(self) -> laravel::Result<Self> {
        for (name, owner) in &self.owners {
            let connection = self.manager.connection(name)?;
            let owner = owner.clone();
            let fence = self.fences.get(name).cloned();
            #[cfg(feature = "sqlite")]
            let file = self.sqlite_files.get(name).cloned();
            let require = move || {
                require_owner(&owner)?;
                match_durable(fence.as_ref())?;
                #[cfg(feature = "sqlite")]
                if let Some(file) = &file {
                    file.verify()?;
                }
                Ok(())
            };
            for connection in std::iter::once(connection).chain(self.readers.get(name).cloned()) {
                let require_query = require.clone();
                let require_transaction = require.clone();
                connection.before_executing(move |_query| {
                    require_query()?;
                    #[cfg(feature = "sqlite")]
                    if _query.driver == laravel::db::Driver::Sqlite {
                        require_sqlite_runtime_statement(&_query.sql)?;
                    }
                    Ok(())
                });
                connection.before_starting_transaction(move |_, _| require_transaction());
            }
        }
        Ok(self)
    }

    #[cfg(feature = "sqlite")]
    fn verify_owned_file(&self, name: &str) -> laravel::Result<()> {
        self.sqlite_files
            .get(name)
            .ok_or(ScopeError::Conflict)?
            .verify()
    }

    #[cfg(feature = "sqlite")]
    fn configure_sqlite(
        authority: &AuthorityVerifier,
        databases: impl IntoIterator<Item = laravel::Result<(TenantId, String, ConnectionConfig)>>,
    ) -> laravel::Result<Self> {
        let mut config = Database::default();
        let mut names = HashMap::new();
        let mut owners = HashMap::new();
        let mut sqlite_files = HashMap::new();
        let mut files = HashSet::new();
        for database in databases {
            let (tenant, name, connection) = database?;
            if name.trim().is_empty() || owners.contains_key(&name) || names.contains_key(&tenant) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "tenant database names and owners must be unique and nonempty",
                )
                .into());
            }
            if let Source::Sqlite(options) = &connection.source
                && !options.in_memory
            {
                let identity = Arc::new(Handle::from_path(&options.filename)?);
                if !files.insert(identity.clone()) {
                    return Err(Error::new(
                        ErrorKind::InvalidInput,
                        "tenant databases must use distinct SQLite files",
                    )
                    .into());
                }
                sqlite_files.insert(
                    name.clone(),
                    Arc::new(SqliteFile {
                        path: options.filename.clone(),
                        identity,
                    }),
                );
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
            sqlite_files,
            readers: HashMap::new(),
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
        let execution = match_durable(fence)?.as_ref().map(Arc::downgrade);
        Ok(TenantConnection {
            execution,
            owner: owner.clone(),
            connection: self.manager.connection(name)?,
            reader: self.readers.get(name).cloned(),
            fence: fence.cloned(),
            update_count: self.update_count,
            #[cfg(feature = "postgres")]
            search_path: self.search_paths.get(name).cloned(),
        })
    }
}

impl ResourceFence {
    async fn current(registry: &RegistryHandle, tenant: &TenantId) -> laravel::Result<Self> {
        let record = registry.active(tenant).await?;
        Ok(Self {
            registry: registry.clone(),
            revision: record.revision().clone(),
        })
    }
}

/// A connection handle whose operations require its owner's scope.
#[derive(Clone)]
pub struct TenantConnection {
    execution: Option<std::sync::Weak<DurableExecution>>,
    owner: TenantSnapshot,
    connection: Connection,
    reader: Option<Connection>,
    fence: Option<ResourceFence>,
    update_count: UpdateCount,
    #[cfg(feature = "postgres")]
    search_path: Option<String>,
}

impl TenantConnection {
    /// Force a guarded schema read before dispatching a configured command.
    pub(crate) async fn verify_configured(&self) -> laravel::Result<()> {
        self.protected(async {
            match &self.connection.configuration().source {
                #[cfg(feature = "sqlite")]
                Source::Sqlite(_) => {
                    self.connection
                        .query("SELECT count(*) FROM sqlite_schema")
                        .scalar::<i64>()
                        .await?
                        .ok_or(ScopeError::Unavailable)?;
                }
                #[cfg(feature = "postgres")]
                Source::Postgres(options) => {
                    let name = self
                        .connection
                        .query("SELECT current_database()")
                        .scalar::<String>()
                        .await?;
                    let account = self
                        .connection
                        .query("SELECT current_user::text")
                        .scalar::<String>()
                        .await?;
                    if name.as_deref() != options.database.as_deref()
                        || account.as_deref() != Some(options.username.as_str())
                    {
                        return Err(ScopeError::Conflict.into());
                    }
                }
                #[cfg(feature = "mysql")]
                Source::MySql(options) | Source::MariaDb(options) => {
                    let name = self
                        .connection
                        .query("SELECT DATABASE()")
                        .scalar::<String>()
                        .await?;
                    let account = self
                        .connection
                        .query("SELECT SUBSTRING_INDEX(CURRENT_USER(), '@', 1)")
                        .scalar::<String>()
                        .await?;
                    let version = self
                        .connection
                        .query("SELECT VERSION()")
                        .scalar::<String>()
                        .await?
                        .ok_or(ScopeError::Unavailable)?;
                    if name.as_deref() != options.database.as_deref()
                        || account.as_deref() != Some(options.username.as_str())
                        || version.contains("MariaDB")
                            != matches!(&self.connection.configuration().source, Source::MariaDb(_))
                    {
                        return Err(ScopeError::Conflict.into());
                    }
                }
                _ => return Err(ScopeError::Unavailable.into()),
            }
            Ok(())
        })
        .await
    }

    fn table(&self, table: &str) -> laravel::Result<laravel::db::Builder> {
        self.checked_table(table, &self.connection)
    }

    fn read_table(&self, table: &str) -> laravel::Result<laravel::db::Builder> {
        let connection = match &self.reader {
            Some(reader) if !self.connection.in_transaction() => reader,
            _ => &self.connection,
        };
        self.checked_table(table, connection)
    }

    fn checked_table(
        &self,
        table: &str,
        connection: &Connection,
    ) -> laravel::Result<laravel::db::Builder> {
        use laravel::db::Driver;

        let allowed = match table.split_once('.') {
            None => column_identifier(table),
            Some((qualifier, table)) => match self.connection.driver() {
                Driver::Sqlite => qualifier == "main" && column_identifier(table),
                Driver::Postgres => column_identifier(qualifier) && column_identifier(table),
                _ => false,
            },
        };
        if !allowed {
            return Err(
                Error::new(ErrorKind::InvalidInput, "invalid tenant table identifier").into(),
            );
        }
        Ok(connection.table(table))
    }

    async fn protected<T, F: Future<Output = laravel::Result<T>>>(
        &self,
        operation: F,
    ) -> laravel::Result<T> {
        if IN_ROW_VISITOR.try_with(|()| ()).is_ok() {
            return Err(ScopeError::Conflict.into());
        }
        within_tenant(&self.owner, async {
            if let Some(context) = match_durable(self.fence.as_ref())? {
                if !self
                    .execution
                    .as_ref()
                    .is_some_and(|lease| lease.ptr_eq(&Arc::downgrade(&context)))
                {
                    return Err(ScopeError::Conflict.into());
                }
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
        self.read(async {
            self.read_table(table)?
                .filter(col("id").eq(id))
                .first::<T>()
                .await
        })
        .await
    }

    async fn read<T>(&self, read: impl Future<Output = laravel::Result<T>>) -> laravel::Result<T> {
        #[cfg(feature = "postgres")]
        if self.search_path.is_some() {
            return self.transaction(async |_| read.await).await;
        }
        self.protected(read).await
    }

    /// Consume a Laravel cursor inside one checked execution, with one
    /// operation lease covering the cursor and all visitor calls. Visit in
    /// integer ID order. The visitor may await backpressure and must finish
    /// before the next row. Catalog operations inside the visitor are denied
    /// because they can deadlock a pinned streaming connection.
    pub async fn visit<T, F, Fut>(&self, table: &str, mut visitor: F) -> laravel::Result<()>
    where
        T: FromRow + Send + 'static,
        F: FnMut(T) -> Fut + Send,
        Fut: Future<Output = laravel::Result<()>> + Send,
    {
        use laravel::stream::TryStreamExt;

        self.read(Box::pin(async {
            let execution = match_durable(self.fence.as_ref())?;
            let mut rows = self.read_table(table)?.order_by("id").cursor::<T>();
            while let Some(row) = rows.try_next().await? {
                require_owner(&self.owner)?;
                if let Some(execution) = &execution {
                    Box::pin(execution.verify_current()).await?;
                }
                IN_ROW_VISITOR.scope((), visitor(row)).await?;
            }
            Ok(())
        }))
        .await
    }

    /// Insert one row using trusted table and column names. Values are bound
    /// as data. The insert joins an enclosing checked transaction if present.
    pub async fn insert<'value>(
        &self,
        table: &str,
        fields: impl IntoIterator<Item = (String, Value<'value>)>,
    ) -> laravel::Result<()> {
        let mut values = Values::new();
        for (column, value) in fields {
            validate_column(&column)?;
            values = values.set(column, value);
        }
        self.transaction(async |connection| {
            connection.table(table)?.insert(values).await?;
            Ok(())
        })
        .await
    }

    /// Delete by integer `id` from the trusted table and return direct rows affected.
    pub async fn delete(&self, table: &str, id: i64) -> laravel::Result<u64> {
        self.transaction(async |connection| {
            let affected = connection
                .table(table)?
                .filter(col("id").eq(id))
                .delete()
                .await?;
            connection.direct_affected_count(affected).await
        })
        .await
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
        validate_column(column)?;
        self.transaction(async |connection| {
            let affected = connection
                .table(table)?
                .filter(col("id").eq(id))
                .update(Values::new().set(column, value))
                .await?;
            connection.direct_affected_count(affected).await
        })
        .await
    }

    async fn direct_affected_count(&self, affected: u64) -> laravel::Result<u64> {
        match self.update_count {
            #[cfg(feature = "sqlite")]
            UpdateCount::SqliteChanges if affected != 0 => {
                // SQLite total_changes includes trigger effects. Read the direct
                // count on the same pinned transaction.
                let count = self
                    .connection
                    .query("SELECT changes()")
                    .scalar::<i64>()
                    .await?
                    .ok_or(ScopeError::Unavailable)?;
                Ok(u64::try_from(count)?)
            }
            #[cfg(feature = "sqlite")]
            UpdateCount::SqliteChanges => Ok(0),
            #[cfg(any(feature = "mysql", feature = "postgres"))]
            UpdateCount::Native => Ok(affected),
        }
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

fn column_identifier(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

// This entry executes only the query builder's single statements and its
// SELECT changes() read. Values are bound separately. Maintenance and initial
// schema installation use a different entry and an explicit central grant.
#[cfg(feature = "sqlite")]
fn require_sqlite_runtime_statement(sql: &str) -> laravel::Result<()> {
    let verb = sql.split_ascii_whitespace().next().unwrap_or_default();
    if sql.contains(';')
        || !["select", "insert", "update", "delete"]
            .iter()
            .any(|allowed| verb.eq_ignore_ascii_case(allowed))
    {
        return Err(ScopeError::Conflict.into());
    }
    Ok(())
}

fn validate_column(column: &str) -> laravel::Result<()> {
    if !column_identifier(column) {
        return Err(Error::new(ErrorKind::InvalidInput, "invalid tenant column identifier").into());
    }
    Ok(())
}

tokio::task_local! {
    static IN_ROW_VISITOR: ();
}

#[cfg(feature = "sqlite")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Authority, run_central, run_tenant};

    #[tokio::test]
    async fn private_native_entry_rechecks_scope_before_queries_and_transaction_begin()
    -> laravel::Result<()> {
        let issuer = Authority::new();
        let a = "school-a".parse::<TenantId>()?;
        let b = "school-b".parse::<TenantId>()?;
        for tenant in [&a, &b] {
            issuer.activate(tenant)?;
        }
        let catalog = run_central(
            issuer.grant_central()?,
            TenantDatabases::sqlite_memory(
                &issuer.verifier(),
                [(a.clone(), "a".into()), (b.clone(), "b".into())],
                async |_, _| Ok(()),
            ),
        )
        .await??;
        let native = catalog.manager.connection("a")?;
        assert_eq!(native.configuration().max_connections, 1);
        assert!(native.configuration().idle_timeout.is_none());
        assert!(native.configuration().max_lifetime.is_none());
        assert_eq!(
            native
                .query("SELECT 1")
                .scalar::<i64>()
                .await
                .unwrap_err()
                .downcast_ref(),
            Some(&ScopeError::Missing),
        );
        run_tenant(
            issuer.grant_tenant(issuer.verifier().snapshot_tenant(&a)?)?,
            async {
                assert_eq!(native.query("SELECT 1").scalar::<i64>().await?, Some(1));
                assert_eq!(
                    native
                        .query("ATTACH DATABASE ':memory:' AS extra")
                        .statement()
                        .await
                        .unwrap_err()
                        .downcast_ref(),
                    Some(&ScopeError::Conflict),
                );
                assert!(
                    native
                        .query("SELECT 1; ATTACH DATABASE ':memory:' AS extra")
                        .unprepared()
                        .await
                        .is_err()
                );
                Ok::<_, laravel::Error>(())
            },
        )
        .await??;
        run_tenant(
            issuer.grant_tenant(issuer.verifier().snapshot_tenant(&b)?)?,
            async {
                assert_eq!(
                    native
                        .query("SELECT 1")
                        .scalar::<i64>()
                        .await
                        .unwrap_err()
                        .downcast_ref(),
                    Some(&ScopeError::Conflict)
                );
                assert_eq!(
                    native.begin().await.unwrap_err().downcast_ref(),
                    Some(&ScopeError::Conflict)
                );
            },
        )
        .await?;
        issuer.rotate_tenant(&a)?;
        run_tenant(
            issuer.grant_tenant(issuer.verifier().snapshot_tenant(&a)?)?,
            async {
                assert!(native.query("SELECT 1").scalar::<i64>().await.is_err());
                assert!(native.begin().await.is_err());
            },
        )
        .await?;
        Ok(())
    }
}
