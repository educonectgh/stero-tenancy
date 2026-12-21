//! Read access to explicitly owned SQLite databases through Laravel Rust.

use std::{
    collections::{HashMap, HashSet},
    io::{Error, ErrorKind},
    path::PathBuf,
};

use laravel::config::database::{ConnectionConfig, Database, SqliteOptions};
use laravel::db::{Connection, DatabaseManager, FromRow, col};
use same_file::Handle;

use crate::{ScopeError, TenantId, current_tenant, scope::within_tenant};

/// An immutable catalog of tenant connections. The native manager is private so
/// all access goes through the scope checks on the catalog and its handles.
pub struct TenantDatabases {
    manager: DatabaseManager,
    names: HashMap<TenantId, String>,
    owners: HashMap<String, TenantId>,
}

impl TenantDatabases {
    /// Configure one named connection per tenant against existing SQLite files.
    ///
    /// Register distinct files from trusted application configuration. Keep
    /// their paths stable and out of the ordinary Laravel database configuration
    /// for the lifetime of this catalog.
    pub fn sqlite(
        databases: impl IntoIterator<Item = (TenantId, String, PathBuf)>,
    ) -> laravel::Result<Self> {
        let mut config = Database::default();
        let mut names = HashMap::new();
        let mut owners = HashMap::new();
        let mut files = HashSet::new();
        for (tenant, name, path) in databases {
            if name.trim().is_empty() || owners.contains_key(&name) || names.contains_key(&tenant) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "tenant database names and owners must be unique and nonempty",
                )
                .into());
            }
            let path = path.canonicalize()?;
            if !path.metadata()?.is_file() || !files.insert(Handle::from_path(&path)?) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "tenant databases must use distinct SQLite files",
                )
                .into());
            }
            let options = SqliteOptions::new().filename(path).read_only(true);
            config.add_connection(&name, ConnectionConfig::sqlite(options));
            names.insert(tenant.clone(), name.clone());
            owners.insert(name, tenant);
        }
        Ok(Self {
            manager: DatabaseManager::new(&config, "."),
            names,
            owners,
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
        let active = current_tenant()?;
        let owner = self
            .owners
            .get(name)
            .filter(|owner| **owner == active)
            .ok_or(ScopeError::Conflict)?;
        Ok(TenantConnection {
            owner: owner.clone(),
            connection: self.manager.connection(name)?,
        })
    }
}

/// A read-only connection handle whose operations require its owner's scope.
#[derive(Clone)]
pub struct TenantConnection {
    owner: TenantId,
    connection: Connection,
}

impl TenantConnection {
    /// Read and decode a row by its integer `id` using Laravel's query builder.
    /// The table name is supplied by application code.
    pub async fn find<T: FromRow>(&self, table: &str, id: i64) -> laravel::Result<Option<T>> {
        within_tenant(&self.owner, async {
            self.connection
                .table(table)
                .filter(col("id").eq(id))
                .first::<T>()
                .await
        })
        .await?
    }

    /// Run guarded reads in a native transaction on this connection.
    ///
    /// The callback receives the same checked handle and may nest a transaction
    /// as a savepoint. Laravel commits on success and rolls back on error.
    pub async fn transaction<T, F>(&self, operation: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&Self) -> laravel::Result<T>,
    {
        // Keep nested native transaction futures off the caller's stack.
        let transaction = Box::pin(self.connection.transaction(async |_| operation(self).await));
        within_tenant(&self.owner, transaction).await?
    }
}
