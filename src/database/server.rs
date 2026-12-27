use super::*;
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
    pub(super) async fn open_server(
        registry: &Arc<SqliteRegistry>,
        bindings: Vec<ServerBinding>,
        limits: Option<ServerPoolLimits>,
        #[cfg(feature = "postgres")] search_paths: HashMap<String, String>,
    ) -> laravel::Result<Self> {
        let authority = registry.verifier();
        authority.require_central()?;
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

pub(super) fn validate_grant_tables(
    tables: &[&str],
    identifier: impl Fn(&str) -> bool,
) -> laravel::Result<()> {
    let mut seen = HashSet::new();
    if tables.is_empty()
        || tables.iter().any(|table| {
            !identifier(table) || table.starts_with("tenancy_") || !seen.insert(*table)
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
