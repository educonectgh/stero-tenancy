//! Experimental shared-row access using distinct PostgreSQL login roles.
//!
//! The role identifies the row owner; a transaction-local marker is an additional
//! fail-closed condition, not an authorization token. No native handle escapes.

use super::*;
use laravel::config::database::PostgresOptions;

use super::postgres::identifier;

const OWNER_COLUMN: &str = "tenant_role";
const SET_MARKER: &str =
    "SELECT pg_catalog.set_config('tenancy.tenant_role', session_user::text, true)";

/// A private shared database catalog, backed by the existing durable registry.
/// Configure a distinct dedicated login per canonical tenant identity and
/// explicitly declare the protected tables in the public schema.
pub struct SharedPostgresDatabases {
    inner: TenantDatabases,
    roles: HashMap<TenantId, String>,
    tables: Arc<HashSet<String>>,
}

impl SharedPostgresDatabases {
    /// Register pre-provisioned roles on the same database and TCP endpoint.
    /// Trusted administrators must maintain stable role mappings and install
    /// restrictive RLS policies, composite keys and least-privilege grants.
    /// This lab constructor never provisions roles, tables or policies.
    pub async fn new(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
        tables: impl IntoIterator<Item = String>,
    ) -> laravel::Result<Self> {
        let attempt = registry
            .verifier()
            .attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(Self::open(&registry, databases, tables).await)
    }

    async fn open(
        registry: &Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
        tables: impl IntoIterator<Item = String>,
    ) -> laravel::Result<Self> {
        registry.verifier().require_central()?;
        let tables: Vec<_> = tables.into_iter().collect();
        let allowed: HashSet<_> = tables.iter().cloned().collect();
        let databases: Vec<_> = databases.into_iter().collect();
        if databases.is_empty()
            || allowed.is_empty()
            || allowed.len() != tables.len()
            || allowed.iter().any(|table| !identifier(table))
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "shared PostgreSQL requires distinct declared tables and runtime roles",
            )
            .into());
        }
        let roles = databases
            .iter()
            .map(|(tenant, _, options)| (tenant.clone(), options.username.clone()))
            .collect();
        let inner = TenantDatabases::open_postgres(
            registry,
            databases
                .into_iter()
                .map(|(tenant, name, options)| (tenant, name, options, None)),
            true,
        )
        .await?;
        Ok(Self {
            inner,
            roles,
            tables: Arc::new(allowed),
        })
    }

    /// Select the connection for a fresh, authorized durable tenant execution.
    pub fn current(&self) -> laravel::Result<SharedPostgresConnection> {
        self.wrap(self.inner.current()?)
    }

    /// A named checkout cannot select another tenant's role.
    pub fn connection(&self, name: &str) -> laravel::Result<SharedPostgresConnection> {
        self.wrap(self.inner.connection(name)?)
    }

    fn wrap(&self, inner: TenantConnection) -> laravel::Result<SharedPostgresConnection> {
        let role = self
            .roles
            .get(&current_tenant()?)
            .ok_or(ScopeError::Conflict)?
            .clone();
        Ok(SharedPostgresConnection {
            inner,
            role,
            tables: self.tables.clone(),
        })
    }
}

/// A checked connection for directly owned shared rows. Models have an integer
/// local id and the text owner column tenant_role. Native access stays private.
#[derive(Clone)]
pub struct SharedPostgresConnection {
    inner: TenantConnection,
    role: String,
    tables: Arc<HashSet<String>>,
}

impl SharedPostgresConnection {
    fn check_table(&self, table: &str) -> laravel::Result<()> {
        require_owner(&self.inner.owner)?;
        if !self.tables.contains(table) {
            return Err(ScopeError::Conflict.into());
        }
        Ok(())
    }

    // Check the physical table on the same native transaction. RLS must be
    // enabled and forced on a non-owned ordinary table. Policies are still
    // trusted administrator configuration; this is not a policy proof.
    async fn verify_table(&self, table: &str) -> laravel::Result<()> {
        let protected = self
            .inner
            .connection
            .query(
                "SELECT count(*) FROM pg_catalog.pg_class c
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                 WHERE n.nspname = 'public' AND c.relname::text = $1::text
                   AND c.relkind = 'r' AND c.relrowsecurity AND c.relforcerowsecurity
                   AND c.relowner <> (SELECT oid FROM pg_catalog.pg_roles WHERE rolname = session_user)",
            )
            .bind(table)
            .scalar::<i64>()
            .await?;
        if protected != Some(1) {
            return Err(ScopeError::Conflict.into());
        }
        Ok(())
    }

    /// Run checked reads and writes inside a native transaction. Nested calls
    /// use savepoints. The existing durable boundary owns the lease through
    /// finalization and quarantines uncertain outcomes.
    pub async fn transaction<T, F>(&self, operation: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(&Self) -> laravel::Result<T>,
    {
        self.inner
            .transaction(async |inner| {
                let role = inner
                    .connection
                    .query(
                        "SELECT r.rolname::text FROM pg_catalog.pg_roles r
                         WHERE r.rolname = session_user AND current_user = session_user
                           AND NOT (r.rolsuper OR r.rolbypassrls OR r.rolcreaterole
                                    OR r.rolcreatedb OR r.rolreplication)
                           AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_auth_members m
                                           WHERE m.member = r.oid)",
                    )
                    .scalar::<String>()
                    .await?;
                if role.as_deref() != Some(self.role.as_str()) {
                    return Err(ScopeError::Conflict.into());
                }
                inner
                    .connection
                    .query("SET LOCAL search_path TO pg_catalog, public, pg_temp")
                    .statement()
                    .await?;
                let marker = inner
                    .connection
                    .query(SET_MARKER)
                    .scalar::<String>()
                    .await?;
                if marker.as_deref() != Some(self.role.as_str()) {
                    return Err(ScopeError::Conflict.into());
                }
                operation(self).await
            })
            .await
    }

    /// Read one row using both a bound owner predicate and the server's RLS.
    /// The physical table must enforce uniqueness on (tenant_role, id).
    pub async fn find<T: FromRow>(&self, table: &str, id: i64) -> laravel::Result<Option<T>> {
        self.check_table(table)?;
        self.transaction(async |connection| {
            connection.verify_table(table).await?;
            connection
                .inner
                .connection
                .table(format!("public.{table}"))
                .filter(col(OWNER_COLUMN).eq(connection.role.as_str()))
                .filter(col("id").eq(id))
                .first::<T>()
                .await
        })
        .await
    }

    /// Change a text field without permitting a tenant transfer or local-id
    /// mutation. Values and owner predicates are bound through Laravel.
    pub async fn update_text(
        &self,
        table: &str,
        id: i64,
        column: &str,
        value: &str,
    ) -> laravel::Result<u64> {
        self.check_table(table)?;
        if !identifier(column) || column == OWNER_COLUMN || column == "id" {
            return Err(ScopeError::Conflict.into());
        }
        self.transaction(async |connection| {
            connection.verify_table(table).await?;
            connection
                .inner
                .connection
                .table(format!("public.{table}"))
                .filter(col(OWNER_COLUMN).eq(connection.role.as_str()))
                .filter(col("id").eq(id))
                .update(Values::new().set(column, value))
                .await
        })
        .await
    }
}
