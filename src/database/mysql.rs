use super::{server::valid_host, *};
use laravel::config::database::{MySqlOptions, SslMode};
use std::net::IpAddr;

/// The Laravel SQL dialect for a MySQL-compatible server.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MySqlFlavor {
    MySql,
    MariaDb,
}

impl MySqlFlavor {
    pub(super) fn connection(self, options: MySqlOptions) -> ConnectionConfig {
        match self {
            Self::MySql => ConnectionConfig::mysql(options),
            Self::MariaDb => ConnectionConfig::mariadb(options),
        }
    }
}

impl TenantDatabases {
    /// Bind pre-provisioned databases on MySQL or MariaDB writers to the
    /// durable registry. Call with the registry's central authority.
    ///
    /// Give each login privileges on its exact database only. The administrator
    /// controls grants and must keep placement stable across catalog lifetimes.
    /// Use verified TLS, or explicitly disable TLS for a local loopback lab.
    #[cfg(feature = "sqlite")]
    pub async fn mysql_durable(
        registry: Arc<SqliteRegistry>,
        flavor: MySqlFlavor,
        databases: impl IntoIterator<Item = (TenantId, String, MySqlOptions)>,
        limits: ServerPoolLimits,
    ) -> laravel::Result<Self> {
        Self::open_mysql(
            RegistryHandle::Legacy(registry),
            flavor,
            databases,
            None,
            limits,
        )
        .await
    }

    /// Use a validated read endpoint for the same databases and roles. The
    /// reader opens read-only sessions. Use a trusted replica of the writer.
    #[cfg(feature = "sqlite")]
    pub async fn mysql_durable_with_reader(
        registry: Arc<SqliteRegistry>,
        flavor: MySqlFlavor,
        databases: impl IntoIterator<Item = (TenantId, String, MySqlOptions)>,
        reader: ReadEndpoint,
        limits: ServerPoolLimits,
    ) -> laravel::Result<Self> {
        Self::open_mysql(
            RegistryHandle::Legacy(registry),
            flavor,
            databases,
            Some(reader),
            limits,
        )
        .await
    }

    /// Bind dedicated MySQL or MariaDB writer databases to the protected registry.
    /// Run in its central scope with restricted logins for each tenant.
    pub async fn mysql_native(
        admission: &crate::durable::NativeAdmission,
        flavor: MySqlFlavor,
        databases: impl IntoIterator<Item = (TenantId, String, MySqlOptions)>,
        limits: ServerPoolLimits,
    ) -> laravel::Result<Self> {
        Self::open_mysql(
            admission.runtime().registry().clone(),
            flavor,
            databases,
            None,
            limits,
        )
        .await
    }

    pub(crate) async fn open_mysql(
        registry: RegistryHandle,
        flavor: MySqlFlavor,
        databases: impl IntoIterator<Item = (TenantId, String, MySqlOptions)>,
        reader: Option<ReadEndpoint>,
        limits: ServerPoolLimits,
    ) -> laravel::Result<Self> {
        let authority = registry.verifier()?;
        let attempt = authority.attempt(crate::audit::Action::Catalog, None, None);
        let result = async {
            authority.require_central()?;
            let mut server = None;
            let mut database_names = HashSet::new();
            let mut accounts = HashSet::new();
            let mut bindings = Vec::new();
            for (tenant, name, options) in databases {
                let database = options.database.as_deref().unwrap_or_default();
                let endpoint = (options.host.to_ascii_lowercase(), options.port);
                if !valid_options(&options, database)
                    || reader.is_some() && server.get_or_insert_with(|| endpoint.clone()) != &endpoint
                    || !database_names.insert(database.to_owned())
                    || !accounts.insert(options.username.clone())
                {
                    return Err(Error::new(
                        ErrorKind::InvalidInput,
                        "expected distinct databases and restricted accounts on valid MySQL-compatible endpoints",
                    ).into());
                }
                let read_config = reader.as_ref().map(|reader| {
                    let (host, port) = reader.address(&options.host, options.port, options.ssl_mode)?;
                    Ok::<_, laravel::Error>(flavor.connection(options.clone().host(host).port(port))
                        .initialize("SET SESSION TRANSACTION READ ONLY"))
                }).transpose()?;
                let mut writer = flavor.connection(options.clone());
                if matches!(registry, RegistryHandle::Native(_)) {
                    // MySQL division by zero may only warn. A scalar subquery
                    // returning two rows fails even without strict SQL mode.
                    let maria = matches!(flavor, MySqlFlavor::MariaDb);
                    writer = writer.initialize(laravel::db::AssertSqlSafe(format!(
                        "SELECT IF(BINARY DATABASE()='{database}'
                            AND BINARY SUBSTRING_INDEX(CURRENT_USER(),'@',1)='{}'
                            AND (VERSION() LIKE '%MariaDB%')={maria}
                            AND COALESCE(CURRENT_ROLE(),'NONE')='NONE'
                            AND NOT EXISTS (
                                SELECT GRANTEE FROM information_schema.USER_PRIVILEGES WHERE PRIVILEGE_TYPE <> 'USAGE'
                                UNION ALL SELECT GRANTEE FROM information_schema.SCHEMA_PRIVILEGES
                                UNION ALL SELECT GRANTEE FROM information_schema.COLUMN_PRIVILEGES
                                UNION ALL SELECT GRANTEE FROM information_schema.TABLE_PRIVILEGES
                                WHERE BINARY TABLE_SCHEMA<>DATABASE() OR IS_GRANTABLE='YES'
                                OR PRIVILEGE_TYPE NOT IN ('SELECT','INSERT','UPDATE','DELETE')
                            ), 1, (SELECT 1 UNION ALL SELECT 2))", options.username)));
                }
                bindings.push((tenant, name, writer, read_config));
            }
            Self::open_server(
                &registry,
                bindings,
                Some(limits),
                #[cfg(feature = "postgres")]
                HashMap::new(),
            ).await
        }.await;
        attempt.finish(result)
    }
}

pub(super) fn valid_options(options: &MySqlOptions, database: &str) -> bool {
    let tls = match options.ssl_mode {
        SslMode::VerifyFull => true,
        SslMode::Disable => {
            options
                .host
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
                && options.ssl_root_cert.is_none()
                && options.ssl_client_cert.is_none()
        }
        _ => false,
    };
    identifier(database, 64)
        && !matches!(
            database,
            "mysql" | "information_schema" | "performance_schema" | "sys"
        )
        && identifier(&options.username, 32)
        && !matches!(options.username.as_str(), "root" | "mysql")
        && valid_host(&options.host)
        && options.port != 0
        && options.socket.is_none()
        && tls
        && options.ssl_client_cert.is_some() == options.ssl_client_key.is_some()
        && !options.enable_cleartext_plugin
        && options.charset == "utf8mb4"
        && options
            .password
            .as_ref()
            .is_some_and(|password| !password.is_empty() && !password.contains('\0'))
}

fn identifier(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}
