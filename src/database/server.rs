use super::*;
use crate::persistent_registry::{
    TenantMetadata,
    fleet::{Provisioner, Removal},
    native::NativeRegistry,
};

pub(super) fn native_owner(store: &NativeRegistry, id: &TenantId) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(store.store_id());
    digest.update(id.canonical_bytes());
    crate::resources::hex(&digest.finalize())
}

pub(super) enum Structural {
    Create,
    Verify,
    Delete,
}

/// A dedicated server allocation with its existing administrative driver.
pub enum NativeServer {
    #[cfg(feature = "postgres")]
    Postgres(PostgresProvisioner<NativeRegistry>),
    #[cfg(feature = "mysql")]
    MySql(MySqlProvisioner<NativeRegistry>),
}

impl NativeServer {
    async fn structural(&self, id: &TenantId, action: Structural) -> laravel::Result<()> {
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(driver) => driver.structural(id, action).await,
            #[cfg(feature = "mysql")]
            Self::MySql(driver) => driver.structural(id, action).await,
        }
    }

    pub(crate) async fn maintain(
        &self,
        id: &TenantId,
        plan: &maintenance::Plan<'_>,
    ) -> laravel::Result<maintenance::Report> {
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(driver) => driver.maintain_target(id, plan).await?,
            #[cfg(feature = "mysql")]
            Self::MySql(driver) => driver.maintain_target(id, plan).await,
        }
    }
}

impl Provisioner for NativeServer {
    #[cfg(feature = "sqlite")]
    fn binding(&self, _: &Arc<SqliteRegistry>) -> laravel::Result<String> {
        Err(ScopeError::Conflict.into())
    }
    fn native_binding(&self, store: &Arc<NativeRegistry>) -> laravel::Result<String> {
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres(driver) => driver.binding(store),
            #[cfg(feature = "mysql")]
            Self::MySql(driver) => driver.binding(store),
        }
    }
    async fn prepare(&self, id: &TenantId, _: &TenantMetadata) -> laravel::Result<()> {
        self.structural(id, Structural::Create).await
    }
    async fn personalize(&self, id: &TenantId, _: &TenantMetadata) -> laravel::Result<()> {
        self.structural(id, Structural::Verify).await
    }
    async fn destroy(&self, permit: Removal<'_>) -> laravel::Result<()> {
        self.structural(permit.tenant_id(), Structural::Delete)
            .await?;
        permit.confirm_deleted();
        Ok(())
    }
}
use std::{net::IpAddr, num::NonZeroU32, time::Duration};

/// A permanent mapping from a tenant to a separately provisioned server database.
/// Choose a distinct opaque UUID for each allocation and persist its binding
/// in trusted configuration. Keep the database name reserved for that binding.
pub struct ServerAllocation {
    pub tenant: TenantId,
    pub database_component: String,
    pub runtime_role: String,
    pub allocation_id: laravel::str::Uuid,
}

/// A read endpoint for the same physical tenant databases and restricted users.
/// A catalog uses the writer's database names, credentials and TLS policy.
#[derive(Clone, Debug)]
pub struct ReadEndpoint {
    host: String,
    port: u16,
}

impl ReadEndpoint {
    pub fn new(host: impl Into<String>, port: u16) -> laravel::Result<Self> {
        let host = host.into();
        if !valid_host(&host) || port == 0 {
            return Err(Error::new(ErrorKind::InvalidInput, "invalid read endpoint").into());
        }
        Ok(Self { host, port })
    }

    pub(super) fn address(
        &self,
        writer: &str,
        port: u16,
        mode: laravel::config::database::SslMode,
    ) -> laravel::Result<(&str, u16)> {
        if (writer.eq_ignore_ascii_case(&self.host) && port == self.port)
            || !verified_transport(&self.host, mode)
        {
            return Err(
                Error::new(ErrorKind::InvalidInput, "invalid read endpoint for writer").into(),
            );
        }
        Ok((&self.host, self.port))
    }
}

pub(super) type ServerBinding = (TenantId, String, ConnectionConfig, Option<ConnectionConfig>);

/// A static pool budget across the configured endpoints of one catalog.
/// Include every concurrently deployed catalog separately in the server budget.
#[derive(Clone, Copy, Debug)]
pub struct ServerPoolLimits {
    per_database: NonZeroU32,
    total: NonZeroU32,
    per_server: NonZeroU32,
    acquire_timeout: Duration,
    idle_timeout: Duration,
}

impl ServerPoolLimits {
    /// Configure per-connection-name and total ceilings, and native checkout
    /// and idle timeouts. Each name reserves its full configured ceiling.
    pub fn new(
        per_database: NonZeroU32,
        total: NonZeroU32,
        acquire_timeout: Duration,
        idle_timeout: Duration,
    ) -> laravel::Result<Self> {
        if per_database > total || acquire_timeout.is_zero() || idle_timeout.is_zero() {
            return Err(Error::new(ErrorKind::InvalidInput, "invalid server pool limits").into());
        }
        Ok(Self {
            per_database,
            total,
            per_server: total,
            acquire_timeout,
            idle_timeout,
        })
    }

    /// Bound each configured endpoint separately within the aggregate budget.
    pub fn with_server_limit(mut self, limit: NonZeroU32) -> laravel::Result<Self> {
        if !(self.per_database..=self.total).contains(&limit) {
            return Err(
                Error::new(ErrorKind::InvalidInput, "invalid per-server pool limit").into(),
            );
        }
        self.per_server = limit;
        Ok(self)
    }
}

impl TenantDatabases {
    /// Static, read-only configured console databases. A typed source is
    /// mandatory; discard no endpoint overrides silently. The host must
    /// provision distinct dedicated databases and read-only logins.
    pub(crate) async fn configured_servers(
        authority: &AuthorityVerifier,
        admission: &NativeAdmission,
        bindings: Vec<(TenantId, String, ConnectionConfig)>,
    ) -> laravel::Result<Self> {
        let mut config = Database::default();
        let mut names = HashMap::new();
        let mut owners = HashMap::new();
        let mut databases = HashSet::new();
        let mut accounts = HashSet::new();
        let mut fences = HashMap::new();
        for (tenant, name, requested) in bindings {
            {
                admission.registry().require_separate_server(&requested)?;
                fences.insert(
                    name.clone(),
                    ResourceFence::current(admission.runtime().registry(), &tenant).await?,
                );
            }
            if requested.write.is_some()
                || requested.read.is_some()
                || requested.password_provider.is_some()
                || !requested.init_sql.is_empty()
            {
                return Err(ScopeError::Conflict.into());
            }
            let (database, account, mut connection) = match &requested.source {
                #[cfg(feature = "postgres")]
                Source::Postgres(options) => {
                    let db = options.database.as_deref().unwrap_or_default();
                    if !super::postgres::identifier(db)
                        || matches!(db, "postgres" | "template0" | "template1")
                        || !super::postgres::identifier(&options.username)
                        || options.username == "postgres"
                        || !valid_host(&options.host)
                        || !verified_transport(&options.host, options.ssl_mode)
                        || options.ssl_client_cert.is_some() != options.ssl_client_key.is_some()
                        || options
                            .password
                            .as_ref()
                            .is_some_and(|p| p.is_empty() || p.contains('\0'))
                        || (options.password.is_none() && options.ssl_client_cert.is_none())
                        || options.port == 0
                        || options.socket.is_some()
                        || options.options.is_some()
                    {
                        return Err(ScopeError::Conflict.into());
                    }
                    (
                        db.to_owned(),
                        options.username.clone(),
                        ConnectionConfig::postgres(options.clone())
                            .initialize("SET default_transaction_read_only = on"),
                    )
                }
                #[cfg(feature = "mysql")]
                Source::MySql(options) | Source::MariaDb(options) => {
                    let db = options.database.as_deref().unwrap_or_default();
                    if !super::mysql::valid_options(options, db) {
                        return Err(ScopeError::Conflict.into());
                    }
                    // The original typed source retains the exact SQL dialect.
                    let database = db.to_owned();
                    let account = options.username.clone();
                    let configured = if matches!(&requested.source, Source::MariaDb(_)) {
                        ConnectionConfig::mariadb(options.clone())
                    } else {
                        ConnectionConfig::mysql(options.clone())
                    }
                    .initialize("SET SESSION TRANSACTION READ ONLY");
                    (database, account, configured)
                }
                _ => return Err(ScopeError::Unavailable.into()),
            };
            if !databases.insert(database)
                || !accounts.insert(account)
                || owners.contains_key(&name)
                || names.contains_key(&tenant)
            {
                return Err(ScopeError::Conflict.into());
            }
            // One short-lived report needs only one physical connection.
            connection.max_connections = 1;
            connection.acquire_timeout = Duration::from_secs(5).into();
            config.add_connection(&name, connection);
            owners.insert(name.clone(), authority.snapshot_tenant(&tenant)?);
            names.insert(tenant, name);
        }
        Self {
            manager: DatabaseManager::new(&config, "."),
            names,
            owners,
            fences,
            #[cfg(feature = "sqlite")]
            sqlite_files: HashMap::new(),
            readers: HashMap::new(),
            update_count: UpdateCount::Native,
            #[cfg(feature = "postgres")]
            search_paths: HashMap::new(),
        }
        .with_runtime_guards()
    }

    pub(super) async fn open_server(
        registry: &RegistryHandle,
        bindings: Vec<ServerBinding>,
        limits: Option<ServerPoolLimits>,
        #[cfg(feature = "postgres")] search_paths: HashMap<String, String>,
    ) -> laravel::Result<Self> {
        let authority = registry.verifier()?;
        authority.require_central()?;
        match registry {
            RegistryHandle::Native(store) => {
                for (_, _, connection, reader) in &bindings {
                    if reader.is_some() {
                        return Err(ScopeError::Conflict.into());
                    }
                    store.require_separate_server(connection)?;
                }
            }
            #[cfg(feature = "sqlite")]
            RegistryHandle::Legacy(_) => {}
        }
        if let Some(limits) = limits {
            let mut by_server = HashMap::new();
            let configs = bindings
                .iter()
                .flat_map(|(_, _, writer, reader)| std::iter::once(writer).chain(reader.as_ref()));
            let mut total = 0;
            for config in configs {
                *by_server.entry(endpoint_key(config)?).or_insert(0usize) += 1;
                total += 1;
            }
            let per_server = (limits.per_server.get() / limits.per_database) as usize;
            if total > (limits.total.get() / limits.per_database) as usize
                || by_server.values().any(|count| *count > per_server)
            {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "tenant connections exceed the catalog's server pool limit",
                )
                .into());
            }
        }

        let mut config = Database::default();
        let mut names = HashMap::new();
        let mut owners = HashMap::new();
        let mut fences = HashMap::new();
        let manager = DatabaseManager::new(&Database::default(), ".");
        let mut readers = HashMap::new();
        for (tenant, name, mut connection, reader) in bindings {
            if name.trim().is_empty() || owners.contains_key(&name) || names.contains_key(&tenant) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "tenant database names and owners must be unique and nonempty",
                )
                .into());
            }
            tune_pool(&mut connection, limits);
            if let Some(mut reader) = reader {
                tune_pool(&mut reader, limits);
                readers.insert(name.clone(), manager.connect(reader)?);
            }
            config.add_connection(&name, connection);
            fences.insert(
                name.clone(),
                ResourceFence::current(registry, &tenant).await?,
            );
            owners.insert(name.clone(), authority.snapshot_tenant(&tenant)?);
            names.insert(tenant, name);
        }

        authority.require_central()?;
        Self {
            manager: DatabaseManager::new(&config, "."),
            names,
            owners,
            fences,
            #[cfg(feature = "sqlite")]
            sqlite_files: HashMap::new(),
            readers,
            update_count: UpdateCount::Native,
            #[cfg(feature = "postgres")]
            search_paths,
        }
        .with_runtime_guards()
    }
}

fn endpoint_key(config: &ConnectionConfig) -> laravel::Result<(String, u16)> {
    let (host, port) = match &config.source {
        #[cfg(feature = "postgres")]
        Source::Postgres(options) => (&options.host, options.port),
        #[cfg(feature = "mysql")]
        Source::MySql(options) | Source::MariaDb(options) => (&options.host, options.port),
        _ => return Err(ScopeError::Conflict.into()),
    };
    let host = host
        .parse::<IpAddr>()
        .map_or_else(|_| host.to_ascii_lowercase(), |ip| ip.to_string());
    Ok((host, port))
}

fn tune_pool(connection: &mut ConnectionConfig, limits: Option<ServerPoolLimits>) {
    connection.max_connections = limits.map_or(2, |limits| limits.per_database.get());
    if let Some(limits) = limits {
        connection.acquire_timeout = limits.acquire_timeout.into();
        connection.idle_timeout = Some(limits.idle_timeout.into());
        connection.max_lifetime = None;
    }
}

pub(super) fn valid_host(host: &str) -> bool {
    host.parse::<IpAddr>().is_ok()
        || (host.len() <= 253
            && host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            }))
}

pub(super) fn verified_transport(host: &str, mode: laravel::config::database::SslMode) -> bool {
    use laravel::config::database::SslMode;
    mode == SslMode::VerifyFull
        || (mode == SslMode::Disable
            && host
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback()))
}

#[cfg(feature = "sqlite")]
pub(super) fn validate_grant_tables(
    tables: &[&str],
    identifier: impl Fn(&str) -> bool,
) -> laravel::Result<()> {
    let mut seen = HashSet::new();
    if tables.is_empty()
        || tables.iter().any(|table| {
            !identifier(table)
                || table.starts_with("tenancy_")
                || table.eq_ignore_ascii_case("migrations")
                || !seen.insert(*table)
        })
    {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "expected distinct, nonreserved runtime tables",
        )
        .into());
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
#[test]
fn runtime_grants_exclude_migration_history() {
    for name in ["migrations", "Migrations", "tenancy_lab_maintenance"] {
        assert!(validate_grant_tables(&["records", name], |_| true).is_err());
    }
    assert!(validate_grant_tables(&["records"], |_| true).is_ok());
}
