use super::*;
use laravel::config::database::PostgresOptions;

impl TenantDatabases {
    /// Bind pre-provisioned PostgreSQL databases and dedicated runtime roles to
    /// the local durable registry. Call from the registry's central scope.
    ///
    /// Supply trusted configuration for one server. Its administrator must
    /// restrict each role to its assigned database and keep that assignment
    /// stable across catalogs. An invalidated catalog must be rebuilt.
    pub async fn postgres_durable(
        registry: Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions)>,
    ) -> laravel::Result<Self> {
        let attempt = registry
            .verifier()
            .attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(
            Self::open_postgres(
                &registry,
                databases
                    .into_iter()
                    .map(|(tenant, name, options)| (tenant, name, options, None)),
                false,
            )
            .await,
        )
    }

    /// Bind tenants to distinct pre-provisioned schemas and roles in one database.
    ///
    /// The administrator must restrict every runtime role to its own schema,
    /// prevent temporary object creation, and keep role grants and ownership
    /// stable for the lifetime of the catalog.
    pub async fn postgres_schema_durable(
        registry: Arc<SqliteRegistry>,
        schemas: impl IntoIterator<Item = (TenantId, String, PostgresOptions, String)>,
    ) -> laravel::Result<Self> {
        let attempt = registry
            .verifier()
            .attempt(crate::audit::Action::Catalog, None, None);
        attempt.finish(
            Self::open_postgres(
                &registry,
                schemas
                    .into_iter()
                    .map(|(tenant, name, options, schema)| (tenant, name, options, Some(schema))),
                true,
            )
            .await,
        )
    }

    pub(super) async fn open_postgres(
        registry: &Arc<SqliteRegistry>,
        databases: impl IntoIterator<Item = (TenantId, String, PostgresOptions, Option<String>)>,
        shared: bool,
    ) -> laravel::Result<Self> {
        let authority = registry.verifier();
        authority.require_central()?;
        let mut config = Database::default();
        let mut names = HashMap::new();
        let mut owners = HashMap::new();
        let mut fences = HashMap::new();
        let mut database_names = HashSet::new();
        let mut shared_database = None;
        let mut roles = HashSet::new();
        let mut server = None;
        let mut schema_names = HashSet::new();
        let mut search_paths = HashMap::new();

        for (tenant, name, options, schema) in databases {
            let endpoint = (options.host.clone(), options.port);
            let database = options.database.as_deref().unwrap_or_default();
            let valid_database = if shared {
                shared_database
                    .get_or_insert_with(|| database.to_owned())
                    .as_str()
                    == database
            } else {
                database_names.insert(database.to_owned())
            };
            if name.trim().is_empty()
                || owners.contains_key(&name)
                || names.contains_key(&tenant)
                || !identifier(database)
                || !identifier(&options.username)
                || options.host.is_empty()
                || options
                    .host
                    .chars()
                    .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':')))
                || options.port == 0
                || options.socket.is_some()
                || options.options.is_some()
                || server.get_or_insert(endpoint.clone()) != &endpoint
                || !valid_database
                || !roles.insert(options.username.clone())
            {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "expected unique tenants and roles with valid database placement on one PostgreSQL server",
                )
                .into());
            }
            if let Some(schema) = schema {
                if !identifier(&schema)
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
            let mut connection = ConnectionConfig::postgres(options);
            connection.max_connections = 2;
            config.add_connection(&name, connection);
            fences.insert(
                name.clone(),
                ResourceFence::current(registry, &tenant).await?,
            );
            owners.insert(name.clone(), authority.snapshot_tenant(&tenant)?);
            names.insert(tenant, name);
        }

        authority.require_central()?;
        Ok(Self {
            manager: DatabaseManager::new(&config, "."),
            names,
            owners,
            fences,
            update_count: UpdateCount::Native,
            search_paths,
        })
    }
}

pub(super) fn identifier(value: &str) -> bool {
    (1..=63).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
