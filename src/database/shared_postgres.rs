//! Experimental shared-row access using distinct PostgreSQL login roles.
//!
//! The role identifies the row owner; a transaction-local marker is an additional
//! fail-closed condition, not an authorization token. No native handle escapes.

use super::*;
use laravel::config::database::PostgresOptions;
use laravel::db::{Builder, Value};

use super::postgres::identifier;
#[cfg(feature = "sqlite")]
use super::shared_schema::SharedTable;
use super::shared_schema::{OwnedTable, Ownership, SharedSchema};

#[cfg(feature = "sqlite")]
const OWNER_COLUMN: &str = "tenant_role";
const SET_MARKER: &str =
    "SELECT pg_catalog.set_config('tenancy.tenant_role', session_user::text, true)";

/// Private shared catalog backed by the existing durable registry.
pub struct SharedPostgresDatabases {
    inner: TenantDatabases,
    roles: HashMap<TenantId, String>,
    schema: Arc<SharedSchema>,
    strict: bool,
}

impl SharedPostgresDatabases {
    /// Compatibility constructor for pre-provisioned directly owned tables
    /// with a fixed tenant_role column and manually audited policies.
    #[cfg(feature = "sqlite")]
    pub async fn new(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
        tables: impl IntoIterator<Item = String>,
    ) -> laravel::Result<Self> {
        let attempt = registry
            .verifier()
            .attempt(crate::audit::Action::Catalog, None, None);
        let result = async {
            registry.verifier().require_central()?;
            let schema = SharedSchema::new(
                tables
                    .into_iter()
                    .map(|name| SharedTable::direct(name, OWNER_COLUMN)),
            )?;
            Self::open(
                &RegistryHandle::Legacy(registry.clone()),
                databases,
                schema,
                false,
            )
            .await
        }
        .await;
        attempt.finish(result)
    }

    /// Register a validated manifest with generated-policy enforcement,
    /// custom ownership columns, secondary rows and explicit global lookups.
    /// Trusted administration installs the schema, keys, grants and policies.
    #[cfg(feature = "sqlite")]
    pub async fn with_schema(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
        schema: SharedSchema,
    ) -> laravel::Result<Self> {
        let attempt = registry
            .verifier()
            .attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(
            Self::open(
                &RegistryHandle::Legacy(registry.clone()),
                databases,
                schema,
                true,
            )
            .await,
        )
    }

    /// Apply generated-policy checks under protected admission.
    pub async fn native(
        admission: &crate::durable::NativeAdmission,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
        schema: SharedSchema,
    ) -> laravel::Result<Self> {
        let runtime = admission.runtime();
        let attempt =
            runtime
                .registry()
                .verifier()?
                .attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(Self::open(runtime.registry(), databases, schema, true).await)
    }

    async fn open(
        registry: &RegistryHandle,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
        schema: SharedSchema,
        strict: bool,
    ) -> laravel::Result<Self> {
        registry.verifier()?.require_central()?;
        let databases: Vec<_> = databases.into_iter().collect();
        if databases.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "shared PostgreSQL requires distinct declared runtime roles",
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
            None,
            None,
        )
        .await?;
        Ok(Self {
            inner,
            roles,
            schema: Arc::new(schema),
            strict,
        })
    }

    /// Select the runtime connection under a fresh durable tenant execution.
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
            schema: self.schema.clone(),
            strict: self.strict,
        })
    }
}

/// Checked connection for declared shared rows. Native access stays private.
#[derive(Clone)]
pub struct SharedPostgresConnection {
    inner: TenantConnection,
    role: String,
    schema: Arc<SharedSchema>,
    strict: bool,
}

impl SharedPostgresConnection {
    fn owned(&self, table: &str) -> laravel::Result<&OwnedTable> {
        require_owner(&self.inner.owner)?;
        self.schema.owned(table).ok_or(ScopeError::Conflict.into())
    }

    fn global(&self, table: &str) -> laravel::Result<()> {
        require_owner(&self.inner.owner)?;
        if !matches!(
            self.schema.tables.get(table),
            Some(Ownership::GlobalReadOnly)
        ) {
            return Err(ScopeError::Conflict.into());
        }
        Ok(())
    }

    fn scoped(&self, table: &str, owned: &OwnedTable) -> Builder {
        self.inner
            .connection
            .table(format!("public.{table}"))
            .filter(col(&owned.owner).eq(self.role.as_str()))
    }

    // On this native transaction, check all declared ancestors, including
    // RLS flags, generated-policy presence and composite key/FK constraints.
    // Trusted migrations still own the exact policy expressions and grants.
    async fn verify_table(&self, table: &str) -> laravel::Result<()> {
        let mut current = table;
        loop {
            let owned = self.owned(current)?;
            let protected = self
                .inner
                .connection
                .query(
                    "SELECT count(*) FROM pg_catalog.pg_class c
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                     WHERE n.nspname = 'public' AND c.relname::text = $1::text
                       AND c.relkind = 'r' AND c.relrowsecurity AND c.relforcerowsecurity
                       AND c.relowner <> (SELECT oid FROM pg_catalog.pg_roles WHERE rolname = session_user)
                       AND (NOT $2::boolean OR (
                           SELECT count(*) FROM pg_catalog.pg_policy p WHERE p.polrelid = c.oid
                             AND p.polcmd = '*' AND p.polqual IS NOT NULL
                             AND p.polwithcheck IS NOT NULL AND p.polroles = ARRAY[0::oid]
                             AND ((p.polname = 'tenancy_admission' AND p.polpermissive)
                               OR (p.polname = 'tenancy_boundary' AND NOT p.polpermissive))
                       ) = 2)",
                )
                .bind(current)
                .bind(self.strict)
                .scalar::<i64>()
                .await?;
            if protected != Some(1) {
                return Err(ScopeError::Conflict.into());
            }
            self.verify_unique(current, owned, "id").await?;
            let Some(parent) = &owned.parent else {
                return Ok(());
            };
            let parent_owned = self.owned(&parent.table)?;
            let foreign = self
                .inner
                .connection
                .query(
                    "SELECT count(*) FROM pg_catalog.pg_constraint k
                     JOIN pg_catalog.pg_class c ON c.oid = k.conrelid
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                     JOIN pg_catalog.pg_class p ON p.oid = k.confrelid
                     JOIN pg_catalog.pg_namespace pn ON pn.oid = p.relnamespace
                     JOIN pg_catalog.pg_attribute co ON co.attrelid = c.oid
                       AND co.attname::text = $2::text
                     JOIN pg_catalog.pg_attribute cf ON cf.attrelid = c.oid
                       AND cf.attname::text = $3::text
                     JOIN pg_catalog.pg_attribute po ON po.attrelid = p.oid
                       AND po.attname::text = $5::text
                     JOIN pg_catalog.pg_attribute pi ON pi.attrelid = p.oid AND pi.attname = 'id'
                     WHERE n.nspname = 'public' AND pn.nspname = 'public'
                       AND c.relname::text = $1::text AND p.relname::text = $4::text
                       AND k.contype = 'f' AND k.convalidated AND NOT k.condeferrable
                       AND co.attnotnull AND cf.attnotnull
                       AND k.conkey = ARRAY[co.attnum, cf.attnum]
                       AND k.confkey = ARRAY[po.attnum, pi.attnum]",
                )
                .bind(current)
                .bind(owned.owner.as_str())
                .bind(parent.foreign_key.as_str())
                .bind(parent.table.as_str())
                .bind(parent_owned.owner.as_str())
                .scalar::<i64>()
                .await?;
            if foreign != Some(1) {
                return Err(ScopeError::Conflict.into());
            }
            current = &parent.table;
        }
    }

    async fn verify_unique(
        &self,
        table: &str,
        owned: &OwnedTable,
        column: &str,
    ) -> laravel::Result<()> {
        let unique = self
            .inner
            .connection
            .query(
                "SELECT count(*) FROM pg_catalog.pg_constraint k
                 JOIN pg_catalog.pg_class c ON c.oid = k.conrelid
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                 JOIN pg_catalog.pg_attribute o ON o.attrelid = c.oid AND o.attname::text = $2::text
                 JOIN pg_catalog.pg_attribute v ON v.attrelid = c.oid AND v.attname::text = $3::text
                 WHERE n.nspname = 'public' AND c.relname::text = $1::text
                   AND k.contype IN ('p','u') AND k.convalidated AND NOT k.condeferrable
                   AND o.attnotnull AND v.attnotnull AND cardinality(k.conkey) = 2
                   AND o.attnum = ANY(k.conkey) AND v.attnum = ANY(k.conkey)",
            )
            .bind(table)
            .bind(owned.owner.as_str())
            .bind(column)
            .scalar::<i64>()
            .await?;
        if unique.is_none_or(|count| count == 0) {
            return Err(ScopeError::Conflict.into());
        }
        Ok(())
    }

    fn writable_field(owned: &OwnedTable, column: &str) -> bool {
        identifier(column)
            && column != "id"
            && column != owned.owner.as_str()
            && !owned
                .parent
                .as_ref()
                .is_some_and(|parent| column == parent.foreign_key.as_str())
    }

    fn fields(owned: &OwnedTable, entries: &[(&str, Value<'_>)]) -> laravel::Result<Values> {
        let mut seen = HashSet::new();
        let mut values = Values::new();
        for (column, value) in entries {
            if !Self::writable_field(owned, column) || !seen.insert(*column) {
                return Err(ScopeError::Conflict.into());
            }
            values = values.set(*column, value.clone());
        }
        Ok(values)
    }

    fn creation_values(
        &self,
        owned: &OwnedTable,
        id: i64,
        supplied_owner: Option<&str>,
        parent_id: Option<i64>,
        entries: &[(&str, Value<'_>)],
    ) -> laravel::Result<Values> {
        if supplied_owner.is_some_and(|owner| owner != self.role.as_str()) {
            return Err(ScopeError::Conflict.into());
        }
        let mut values = Self::fields(owned, entries)?
            .set("id", id)
            .set(&owned.owner, self.role.as_str());
        match (&owned.parent, parent_id) {
            (None, None) => {}
            (Some(parent), Some(key)) => values = values.set(&parent.foreign_key, key),
            _ => return Err(ScopeError::Conflict.into()),
        }
        Ok(values)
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

    /// Read an owned row, never an unscoped global lookup.
    pub async fn find<T: FromRow>(&self, table: &str, id: i64) -> laravel::Result<Option<T>> {
        let owned = self.owned(table)?;
        self.transaction(async |connection| {
            connection.verify_table(table).await?;
            connection
                .scoped(table, owned)
                .filter(col("id").eq(id))
                .first::<T>()
                .await
        })
        .await
    }

    /// Insert bound values with automatic assignment of the authenticated
    /// owner. An explicitly different owner is refused, not overwritten.
    pub async fn insert(
        &self,
        table: &str,
        id: i64,
        supplied_owner: Option<&str>,
        parent_id: Option<i64>,
        entries: &[(&str, Value<'_>)],
    ) -> laravel::Result<u64> {
        let owned = self.owned(table)?;
        let values = self.creation_values(owned, id, supplied_owner, parent_id, entries)?;
        self.transaction(async |connection| {
            connection.verify_table(table).await?;
            connection
                .inner
                .connection
                .table(format!("public.{table}"))
                .insert(values)
                .await
        })
        .await
    }

    /// Upsert a directly owned row by the compound (owner, id) key.
    /// Ownership and identity are immutable. Child upserts are deliberately
    /// rejected: callers must create the child or update its non-key fields.
    pub async fn upsert(
        &self,
        table: &str,
        id: i64,
        supplied_owner: Option<&str>,
        entries: &[(&str, Value<'_>)],
    ) -> laravel::Result<u64> {
        let owned = self.owned(table)?;
        if owned.parent.is_some() || entries.is_empty() {
            return Err(ScopeError::Conflict.into());
        }
        let values = self.creation_values(owned, id, supplied_owner, None, entries)?;
        let columns = entries
            .iter()
            .map(|(column, _)| *column)
            .collect::<Vec<_>>();
        self.transaction(async |connection| {
            connection.verify_table(table).await?;
            connection
                .inner
                .connection
                .table(format!("public.{table}"))
                .upsert(values, [owned.owner.as_str(), "id"], columns)
                .await
        })
        .await
    }

    /// Update bound values without changing owner, local id or parent key.
    pub async fn update_fields(
        &self,
        table: &str,
        id: i64,
        entries: &[(&str, Value<'_>)],
    ) -> laravel::Result<u64> {
        let owned = self.owned(table)?;
        if entries.is_empty() {
            return Err(ScopeError::Conflict.into());
        }
        let values = Self::fields(owned, entries)?;
        self.transaction(async |connection| {
            connection.verify_table(table).await?;
            connection
                .scoped(table, owned)
                .filter(col("id").eq(id))
                .update(values)
                .await
        })
        .await
    }

    pub async fn update_text(
        &self,
        table: &str,
        id: i64,
        column: &str,
        value: &str,
    ) -> laravel::Result<u64> {
        self.update_fields(table, id, &[(column, value.into())])
            .await
    }

    /// Delete a tenant-owned row; database foreign keys govern dependents.
    pub async fn delete(&self, table: &str, id: i64) -> laravel::Result<u64> {
        let owned = self.owned(table)?;
        self.transaction(async |connection| {
            connection.verify_table(table).await?;
            connection
                .scoped(table, owned)
                .filter(col("id").eq(id))
                .delete()
                .await
        })
        .await
    }

    /// Scoped exists validation by local key.
    pub async fn exists_id(&self, table: &str, id: i64) -> laravel::Result<bool> {
        let owned = self.owned(table)?;
        self.transaction(async |connection| {
            connection.verify_table(table).await?;
            connection
                .scoped(table, owned)
                .filter(col("id").eq(id))
                .exists()
                .await
        })
        .await
    }

    /// Scoped uniqueness validation on a non-null text column. The physical
    /// non-deferrable unique (owner, column) constraint is mandatory.
    /// This is advisory; concurrent writes still rely on that constraint.
    pub async fn is_unique_text(
        &self,
        table: &str,
        column: &str,
        value: &str,
        except_id: Option<i64>,
    ) -> laravel::Result<bool> {
        let owned = self.owned(table)?;
        if !Self::writable_field(owned, column) {
            return Err(ScopeError::Conflict.into());
        }
        self.transaction(async |connection| {
            connection.verify_table(table).await?;
            connection.verify_unique(table, owned, column).await?;
            let mut query = connection
                .scoped(table, owned)
                .filter(col(column).eq(value));
            if let Some(id) = except_id {
                query = query.filter(col("id").ne(id));
            }
            Ok(!query.exists().await?)
        })
        .await
    }

    /// Eager-load child rows for a set of local parent ids, joined on both
    /// owner and parent id. Keep the parent key in the decoded child model
    /// to group results. Empty input is explicitly empty.
    pub async fn children_for<T: FromRow>(
        &self,
        parent_table: &str,
        child_table: &str,
        parent_ids: &[i64],
    ) -> laravel::Result<Vec<T>> {
        let parent = self.owned(parent_table)?;
        let child = self.owned(child_table)?;
        let link = child.parent.as_ref().ok_or(ScopeError::Conflict)?;
        if link.table.as_str() != parent_table {
            return Err(ScopeError::Conflict.into());
        }
        if parent_ids.is_empty() {
            // Still enforce durable freshness and physical relationship checks.
            return self
                .transaction(async |connection| {
                    connection.verify_table(child_table).await?;
                    Ok(Vec::new())
                })
                .await;
        }
        self.transaction(async |connection| {
            connection.verify_table(child_table).await?;
            connection
                .inner
                .connection
                .table(format!("public.{child_table} as child_row"))
                .join(
                    format!("public.{parent_table} as parent_row"),
                    col(format!("child_row.{}", child.owner))
                        .eq(col(format!("parent_row.{}", parent.owner)))
                        & col(format!("child_row.{}", link.foreign_key)).eq(col("parent_row.id")),
                )
                .filter(col(format!("child_row.{}", child.owner)).eq(connection.role.as_str()))
                .filter(col(format!("parent_row.{}", parent.owner)).eq(connection.role.as_str()))
                .filter(col("parent_row.id").is_in(parent_ids.iter().copied()))
                .select(["child_row.*"])
                .order_by(col("child_row.id"))
                .get::<T>()
                .await
        })
        .await
    }

    /// Explicitly read a declared global lookup. Tenant tables cannot use
    /// this method; runtime grants must not allow any writes to the lookup.
    pub async fn find_global<T: FromRow>(
        &self,
        table: &str,
        id: i64,
    ) -> laravel::Result<Option<T>> {
        self.global(table)?;
        self.transaction(async |connection| {
            let read_only = connection
                .inner
                .connection
                .query(
                    "SELECT count(*) FROM pg_catalog.pg_class c
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                     WHERE n.nspname = 'public' AND c.relname::text = $1::text
                       AND c.relkind = 'r' AND NOT c.relrowsecurity
                       AND c.relowner <> (SELECT oid FROM pg_catalog.pg_roles WHERE rolname = session_user)
                       AND NOT pg_catalog.has_table_privilege(
                         current_user, c.oid, 'INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER')
                       AND NOT pg_catalog.has_any_column_privilege(
                         current_user, c.oid, 'INSERT,UPDATE,REFERENCES')",
                )
                .bind(table)
                .scalar::<i64>()
                .await?;
            if read_only != Some(1) {
                return Err(ScopeError::Conflict.into());
            }
            connection
                .inner
                .connection
                .table(format!("public.{table}"))
                .filter(col("id").eq(id))
                .first::<T>()
                .await
        })
        .await
    }
}
