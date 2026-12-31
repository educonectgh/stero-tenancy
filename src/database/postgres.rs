use super::server::{valid_host, verified_transport};
use super::*;
use laravel::config::database::PostgresOptions;

impl TenantDatabases {
    /// Bind dedicated PostgreSQL writer databases to the protected registry.
    /// Run in its central scope with restricted roles for each tenant.
    pub async fn postgres_native(
        admission: &crate::durable::NativeAdmission,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
        limits: Option<ServerPoolLimits>,
    ) -> laravel::Result<Self> {
        Self::dedicated_postgres(
            admission.runtime().registry().clone(),
            databases,
            limits,
            None,
        )
        .await
    }

    pub(crate) async fn dedicated_postgres(
        registry: RegistryHandle,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
        limits: Option<ServerPoolLimits>,
        reader: Option<&ReadEndpoint>,
    ) -> laravel::Result<Self> {
        let attempt = registry
            .verifier()?
            .attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(
            Self::open_postgres(
                &registry,
                databases
                    .into_iter()
                    .map(|(tenant, name, options)| (tenant, name, options, None)),
                false,
                limits,
                reader,
            )
            .await,
        )
    }

    /// Bind pre-provisioned PostgreSQL databases and dedicated runtime roles to
    /// the local durable registry. Call from the registry's central scope.
    ///
    /// Supply trusted configuration for one server. Its administrator must
    /// restrict each role to its assigned database and keep that assignment
    /// stable across catalogs. An invalidated catalog must be rebuilt.
    #[cfg(feature = "sqlite")]
    pub async fn postgres_durable(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
    ) -> laravel::Result<Self> {
        Self::dedicated_postgres(RegistryHandle::Legacy(registry), databases, None, None).await
    }

    /// Bind PostgreSQL databases across validated writer endpoints with explicit
    /// per-server and aggregate budgets. Keep login names and databases distinct.
    #[cfg(feature = "sqlite")]
    pub async fn postgres_durable_with_limits(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
        limits: ServerPoolLimits,
    ) -> laravel::Result<Self> {
        Self::dedicated_postgres(
            RegistryHandle::Legacy(registry),
            databases,
            Some(limits),
            None,
        )
        .await
    }

    /// Route ordinary reads to a PostgreSQL physical standby and keep all
    /// mutations and transactions on the writer. A reader failure is returned
    /// to the caller. Supply a standby of the same trusted cluster.
    #[cfg(feature = "sqlite")]
    pub async fn postgres_durable_with_reader(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
        reader: ReadEndpoint,
        limits: ServerPoolLimits,
    ) -> laravel::Result<Self> {
        Self::dedicated_postgres(
            RegistryHandle::Legacy(registry),
            databases,
            Some(limits),
            Some(&reader),
        )
        .await
    }

    /// Bind tenants to distinct pre-provisioned schemas and roles in one database.
    ///
    /// The administrator must restrict every runtime role to its own schema,
    /// prevent temporary object creation, and keep role grants and ownership
    /// stable for the lifetime of the catalog.
    #[cfg(feature = "sqlite")]
    pub async fn postgres_schema_durable(
        registry: Arc<SqliteRegistry>,
        schemas: impl IntoIterator<Item = (TenantId, String, PostgresOptions, String)>,
    ) -> laravel::Result<Self> {
        Self::schemas(&RegistryHandle::Legacy(registry), schemas).await
    }

    /// Bind pre-provisioned tenant schemas to the protected registry.
    pub async fn postgres_schema_native(
        admission: &crate::durable::NativeAdmission,
        schemas: impl IntoIterator<Item = (TenantId, String, PostgresOptions, String)>,
    ) -> laravel::Result<Self> {
        Self::schemas(admission.runtime().registry(), schemas).await
    }

    async fn schemas(
        registry: &RegistryHandle,
        schemas: impl IntoIterator<Item = (TenantId, String, PostgresOptions, String)>,
    ) -> laravel::Result<Self> {
        let attempt = registry
            .verifier()?
            .attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(
            Self::open_postgres(
                registry,
                schemas
                    .into_iter()
                    .map(|(tenant, name, options, schema)| (tenant, name, options, Some(schema))),
                true,
                None,
                None,
            )
            .await,
        )
    }

    pub(super) async fn open_postgres(
        registry: &RegistryHandle,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions, Option<String>)>,
        shared: bool,
        limits: Option<ServerPoolLimits>,
        reader: Option<&ReadEndpoint>,
    ) -> laravel::Result<Self> {
        registry.verifier()?.require_central()?;
        let mut bindings = Vec::new();
        let mut database_names = HashSet::new();
        let mut shared_database = None;
        let mut roles = HashSet::new();
        let mut server = None;
        let mut schema_names = HashSet::new();
        let mut search_paths = HashMap::new();

        for (tenant, name, options, schema) in databases {
            let endpoint = (options.host.to_ascii_lowercase(), options.port);
            let database = options.database.as_deref().unwrap_or_default();
            let valid_database = if shared {
                shared_database
                    .get_or_insert_with(|| database.to_owned())
                    .as_str()
                    == database
            } else {
                database_names.insert(database.to_owned())
            };
            if !identifier(database)
                || !identifier(&options.username)
                || !valid_host(&options.host)
                || !verified_transport(&options.host, options.ssl_mode)
                || options.ssl_client_cert.is_some() != options.ssl_client_key.is_some()
                || options
                    .password
                    .as_ref()
                    .is_some_and(|password| password.is_empty() || password.contains('\0'))
                || (options.password.is_none() && options.ssl_client_cert.is_none())
                || options.port == 0
                || options.socket.is_some()
                || options.options.is_some()
                || (shared || reader.is_some() || limits.is_none())
                    && server.get_or_insert(endpoint.clone()) != &endpoint
                || !valid_database
                || !roles.insert(options.username.clone())
            {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "expected unique tenants and roles with valid PostgreSQL database placement",
                )
                .into());
            }
            if let Some(ref schema) = schema {
                if !identifier(schema)
                    || schema.starts_with("pg_")
                    || matches!(schema.as_str(), "public" | "information_schema")
                    || !schema_names.insert(schema.clone())
                {
                    return Err(Error::new(
                        ErrorKind::InvalidInput,
                        "expected distinct tenant schemas in one PostgreSQL database",
                    )
                    .into());
                }
                search_paths.insert(name.clone(), format!("pg_catalog, \"{schema}\", pg_temp"));
            }
            let read_config = reader.map(|reader| {
                let (host, port) = reader.address(&options.host, options.port, options.ssl_mode)?;
                Ok::<_, laravel::Error>(ConnectionConfig::postgres(options.clone().host(host).port(port))
                    .initialize("SELECT 1 / CASE WHEN pg_catalog.pg_is_in_recovery() THEN 1 ELSE 0 END"))
            }).transpose()?;
            // The identifier checks above restrict both substitutions to ASCII
            // letters, digits and underscores. Check each physical pool session.
            let mut writer = ConnectionConfig::postgres(options.clone());
            if matches!(registry, RegistryHandle::Native(_)) {
                let namespace = match schema {
                    None => "pg_catalog.current_schema()='public'".to_owned(),
                    Some(schema) => format!("pg_catalog.has_schema_privilege('{schema}', 'USAGE')
                        AND NOT pg_catalog.has_schema_privilege('{schema}', 'CREATE')
                        AND NOT EXISTS (SELECT FROM pg_catalog.pg_namespace
                            WHERE nspname <> '{schema}' AND nspname !~ '^pg_' AND nspname <> 'information_schema'
                            AND pg_catalog.has_schema_privilege(oid, 'USAGE'))"),
                };
                writer = writer.initialize(laravel::db::AssertSqlSafe(format!(
                    "SELECT 1 / CASE WHEN EXISTS (
                        SELECT FROM pg_catalog.pg_roles r
                        WHERE r.rolname=current_user AND current_user='{}'
                        AND session_user=current_user AND pg_catalog.current_database()='{}'
                        AND NOT (rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls)
                        AND NOT EXISTS (SELECT FROM pg_catalog.pg_auth_members WHERE member=r.oid)
                        AND NOT pg_catalog.has_database_privilege(current_database(),'CREATE,TEMP')
                        AND NOT pg_catalog.has_schema_privilege('public','CREATE')
                        AND {namespace}
                    ) THEN 1 ELSE 0 END", options.username, database)));
            }
            bindings.push((tenant, name, writer, read_config));
        }

        Self::open_server(registry, bindings, limits, search_paths).await
    }
}

pub(super) fn identifier(value: &str) -> bool {
    (1..=63).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
