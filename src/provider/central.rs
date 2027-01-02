//! Opt-in installation against the application's configured central database.
use super::{DatabaseAdapter, DatabaseSettings, Layout, Migration, Tenancy, central_source};
use crate::{Authority, AuthorityVerifier, ScopeError, current_tenant, run_central};
#[cfg(any(feature = "postgres", feature = "mysql"))]
use laravel::config::database::SslMode;
use laravel::{
    Result,
    config::database::{ConnectionConfig, Database, Source},
    container::Registrar,
    db::{DatabaseManager, Driver, Transaction},
};
use std::{
    fmt,
    fs::File,
    path::{Path, PathBuf},
    time::Duration,
};

const TABLE: &str = "tenancy_fields";

/// Explicit, package-owned central schema installation configuration.
/// A missing override resolves the named central or configured default
/// connection. Empty operator permissions still grant no authority.
#[derive(Clone, Default)]
pub struct CentralTenancy {
    pub connection: Option<ConnectionConfig>,
    pub install_uids: Vec<u32>,
}

impl CentralTenancy {
    // Previously published applications store operator settings separately.
    // Never merge allowlists or silently override a privileged connection.
    pub(super) fn settings(config: &laravel::config::Config) -> laravel::Result<Option<&Self>> {
        let standalone = config.get::<Self>().filter(|s| s.is_configured());
        let nested = config
            .get::<super::TenancyConfig>()
            .map(|s| &s.installation);
        if standalone.is_some() && nested.is_some_and(Self::is_configured) {
            return Err(std::io::Error::other("configure tenancy.installation only once: remove the separate CentralTenancy section").into());
        }
        Ok(standalone.or(nested))
    }

    pub(super) fn is_configured(&self) -> bool {
        self.connection.is_some() || !self.install_uids.is_empty()
    }
    /// Resolve a snapshot of the trusted Laravel configuration, not a
    /// dynamically scoped database manager default. This is policy only:
    /// no connection, privileges, or operator authority are granted here.
    /// Explicit overrides may use a different login on the named central
    /// target; without a name they explicitly designate the central target.
    pub fn resolve_connection(
        &self,
        database: &Database,
        settings: &DatabaseSettings,
        base_path: &Path,
    ) -> Result<ConnectionConfig> {
        let named = settings.central_connection.as_deref();
        if settings.tenant_template.as_ref().is_some_and(|name| {
            !database.connections.contains_key(name)
                || named == Some(name.as_str())
                || (self.connection.is_none() && named.is_none() && name == &database.default)
        }) {
            return Err(InstallError::Invalid.into());
        }
        let selected = match (&self.connection, named) {
            (Some(override_config), Some(name)) => {
                let named = central_source::normalize(
                    database
                        .connections
                        .get(name)
                        .ok_or(InstallError::Connection)?,
                    None,
                )?;
                let connection = central_source::normalize(override_config, None)?;
                if !central_source::same_target(&named.source, &connection.source) {
                    return Err(InstallError::Invalid.into());
                }
                connection
            }
            (Some(connection), None) => central_source::normalize(connection, None)?,
            (None, Some(name)) => central_source::normalize(
                database
                    .connections
                    .get(name)
                    .ok_or(InstallError::Connection)?,
                None,
            )?,
            (None, None) => central_source::normalize(
                database
                    .connections
                    .get(&database.default)
                    .ok_or(InstallError::Connection)?,
                Some(base_path),
            )?,
        };
        let actual = central_source::adapter(&selected)?;
        if settings
            .central_adapter
            .is_some_and(|adapter| actual != adapter)
        {
            return Err(InstallError::Invalid.into());
        }
        Ok(selected)
    }
}

pub(super) struct ConfiguredInstaller {
    tenancy: Option<super::TenancyConfig>,
    config: CentralTenancy,
    database: Database,
    settings: DatabaseSettings,
    base_path: PathBuf,
    #[cfg(feature = "sqlite")]
    tenant_files: Vec<PathBuf>,
    tenant_servers: Vec<ConnectionConfig>,
}

#[derive(Debug)]
pub(crate) enum InstallError {
    Missing,
    Connection,
    Denied,
    Invalid,
    Scope,
    Ambiguous,
    Busy,
    Migrations,
    Writer,
    Enrollment,
    Allocation,
    MigrationAccess,
    Recovery,
    Layout,
    TriggerVisibility,
    Database,
    Change,
    #[cfg(feature = "sqlite")]
    FilesystemPrivilege,
    CreatePrivilege,
    #[cfg(feature = "postgres")]
    SchemaUsage,
    TableOwnership,
    AlterPrivilege,
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Connection => "Missing Laravel central connection. Check database.default or TENANCY_CENTRAL_CONNECTION in src/config/tenancy.rs. Verify the selected database with cargo run --locked -- migrate:status before enrollment",
            Self::Missing => "tenancy:install has no authorized central schema adapter. Check Laravel's central connection and tenancy.installation.install_uids in src/config/tenancy.rs. Verify id -u and cargo run --locked -- migrate:status before stero-tenancy tenancy:install --app",
            Self::Denied => "tenancy:install denied: configure tenancy.installation.install_uids for the trusted operator in src/config/tenancy.rs. Verify id -u and retry stero-tenancy tenancy:install --app",
            Self::Invalid => "tenancy:install invalid central connection or conflicting tenant mapping. Check src/config/tenancy.rs central_adapter, Laravel default or TENANCY_CENTRAL_CONNECTION, TLS and routing options. Verify cargo run --locked -- migrate:status on the selected connection",
            Self::Scope => "tenancy:install requires an unscoped operator command",
            Self::Ambiguous => "tenancy:install has multiple central schema adapters configured",
            Self::Busy => "tenancy:install could not acquire the exclusive central schema lock",
            Self::Migrations => "tenancy:install requires the published central migrations. Run cargo run --locked -- migrate on the selected connection (migrate --database central only if named central), then stero-tenancy tenancy:install --app",
            Self::Writer => "Missing or invalid restricted writer. Set tenancy.writer_connection in src/config/tenancy.rs to a separate restricted login on the same Laravel database. Verify grants in docs/tenancy/application.md before retrying stero-tenancy tenancy:install --app",
            Self::Enrollment => "Cannot find registry protection. Check tenancy.protection_directory in src/config/tenancy.rs. Only for a fresh migrated registry run stero-tenancy tenancy:install --app. Preserve existing state for offline recovery",
            Self::Allocation => "Check tenancy.migrations.targets, control connection and allocation identities in src/config/tenancy.rs against the provisioned tenant databases, then retry stero-tenancy tenancy:migrate --preview",
            Self::MigrationAccess => "Tenant migration denied. Verify id -u, selected tenants and explicit preview_uids or apply_uids in src/config/tenancy.rs before retrying stero-tenancy tenancy:migrate --preview",
            Self::Recovery => "Cannot verify the native registry. Inspect the selected schema, writer_connection permissions and protection_directory in src/config/tenancy.rs. Preserve both registry and journal for offline review. See docs/tenancy/application.md",
            Self::Layout => "tenancy:install found an unexpected central schema; inspect before retrying",
            Self::TriggerVisibility => "tenancy:install requires a direct TRIGGER grant covering the central database to verify its schema",
            Self::Database => "tenancy:install central database unavailable or operation unconfirmed. Check Laravel credentials, privileges and cargo run --locked -- migrate:status on the selected connection. Inspect protection state before retrying stero-tenancy tenancy:install --app",
            Self::Change => "tenancy:install schema change failed or is unconfirmed; inspect before retrying",
            #[cfg(feature = "sqlite")]
            Self::FilesystemPrivilege => "tenancy:install requires read/write access to the existing SQLite central file and write/search access to its directory",
            Self::CreatePrivilege => "tenancy:install central schema creation requires CREATE privileges on the configured central database/schema",
            #[cfg(feature = "postgres")]
            Self::SchemaUsage => "tenancy:install requires USAGE on the configured PostgreSQL public schema",
            Self::TableOwnership => "tenancy:install requires the configured PostgreSQL login to own the existing tenancy_fields table",
            Self::AlterPrivilege => "tenancy:install central schema upgrade requires ALTER privileges/ownership (MySQL/MariaDB: direct ALTER, CREATE and INSERT grants)",
        })
    }
}
impl std::error::Error for InstallError {}

pub(super) fn bind(app: &mut Registrar) {
    app.singleton(|app| async move {
        let config = app.config();
        let unified = config.get::<super::TenancyConfig>();
        let database = config.get::<Database>().cloned().unwrap_or_default();
        let template = unified
            .and_then(|tenancy| tenancy.database.tenant_template.as_ref())
            .and_then(|name| config.get::<Database>()?.connections.get(name));
        Ok(ConfiguredInstaller {
            tenancy: config.get::<super::TenancyConfig>().cloned(),
            config: CentralTenancy::settings(config)?
                .cloned()
                .unwrap_or_default(),
            database,
            settings: unified
                .map(|tenancy| tenancy.database.clone())
                .unwrap_or_default(),
            base_path: config.app.base_path.clone(),
            #[cfg(feature = "sqlite")]
            tenant_files: config
                .get::<Tenancy>()
                .into_iter()
                .chain(unified.map(|tenancy| &tenancy.reports))
                .flat_map(|tenancy| &tenancy.tenants)
                .map(|(_, path)| path.clone())
                .chain(
                    template
                        .into_iter()
                        .filter_map(|connection| match &connection.source {
                            Source::Sqlite(options) => Some(options.filename.clone()),
                            _ => None,
                        }),
                )
                .collect(),
            tenant_servers: config
                .get::<Tenancy>()
                .into_iter()
                .chain(unified.map(|tenancy| &tenancy.reports))
                .flat_map(|tenancy| &tenancy.servers)
                .map(|(_, connection)| connection.clone())
                .chain(template.cloned())
                .collect(),
        })
    });
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
fn valid_server(host: &str, port: u16, ssl: SslMode, db: Option<&str>, user: &str) -> bool {
    port != 0
        && !host.is_empty()
        && (ssl == SslMode::VerifyFull
            || (ssl == SslMode::Disable
                && host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())))
        && db.is_some_and(|value| !value.is_empty() && !value.contains('\0'))
        && !user.is_empty()
        && !user.contains('\0')
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
fn valid_credentials(password: Option<&str>, cert: bool, key: bool) -> bool {
    cert == key
        && (cert || password.is_some())
        && password.is_none_or(|value| !value.is_empty() && !value.contains('\0'))
}

impl ConfiguredInstaller {
    pub(super) fn is_configured(&self) -> bool {
        self.config.is_configured()
    }

    fn authorize(&self) -> Result<()> {
        if current_tenant() != Err(ScopeError::Missing) {
            return Err(InstallError::Scope.into());
        }
        if !self.is_configured() {
            return Err(InstallError::Missing.into());
        }
        let uid = rustix::process::getuid();
        if uid != rustix::process::geteuid() || !self.config.install_uids.contains(&uid.as_raw()) {
            return Err(InstallError::Denied.into());
        }
        Ok(())
    }

    pub(super) async fn run(&self) -> Result<()> {
        self.authorize()?;
        let requested =
            self.config
                .resolve_connection(&self.database, &self.settings, &self.base_path)?;
        let authority = Authority::new();
        run_central(authority.grant_central()?, async {
            let verifier = authority.verifier();
            verifier.require_central()?;
            self.install(&requested, &authority).await
        })
        .await?
    }

    fn validate(
        &self,
        requested: &ConnectionConfig,
        _exclusive: bool,
    ) -> Result<(ConnectionConfig, Option<File>)> {
        if requested.read.is_some()
            || requested.write.is_some()
            || requested.password_provider.is_some()
            || !requested.init_sql.is_empty()
        {
            return Err(InstallError::Invalid.into());
        }
        // Require a typed, supported tenant target with no endpoint overrides.
        if self.tenant_servers.iter().any(|tenant| {
            tenant.read.is_some()
                || tenant.write.is_some()
                || DatabaseAdapter::from_source(&tenant.source).is_none()
        }) {
            return Err(InstallError::Invalid.into());
        }
        #[cfg(feature = "sqlite")]
        if self.tenant_files.iter().any(|path| !path.is_absolute())
            || self.tenant_servers.iter().any(|tenant| {
                matches!(&tenant.source, Source::Sqlite(options) if !options.filename.is_absolute())
            })
        {
            return Err(InstallError::Invalid.into());
        }
        let (mut connection, lock) =
            match &requested.source {
                #[cfg(feature = "sqlite")]
                Source::Sqlite(options) => {
                    if options.in_memory
                        || options.read_only
                        || options.create_if_missing
                        || options.shared_cache
                        || options.vfs.is_some()
                        || !options.filename.is_absolute()
                    {
                        return Err(InstallError::Invalid.into());
                    }
                    let file = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&options.filename)
                        .map_err(|error| {
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::PermissionDenied
                                    | std::io::ErrorKind::ReadOnlyFilesystem
                            ) {
                                InstallError::FilesystemPrivilege
                            } else {
                                InstallError::Invalid
                            }
                        })?;
                    if !file
                        .metadata()
                        .map_err(|_| InstallError::Invalid)?
                        .is_file()
                    {
                        return Err(InstallError::Invalid.into());
                    }
                    let identity = same_file::Handle::from_file(
                        file.try_clone().map_err(|_| InstallError::Invalid)?,
                    )
                    .map_err(|_| InstallError::Invalid)?;
                    if self
                        .tenant_files
                        .iter()
                        .chain(self.tenant_servers.iter().filter_map(
                            |tenant| match &tenant.source {
                                Source::Sqlite(options) => Some(&options.filename),
                                _ => None,
                            },
                        ))
                        .any(|path| {
                            path == &options.filename
                                || same_file::Handle::from_path(path)
                                    .is_ok_and(|other| other == identity)
                        })
                    {
                        return Err(InstallError::Invalid.into());
                    }
                    if _exclusive {
                        let directory = options.filename.parent().ok_or(InstallError::Invalid)?;
                        rustix::fs::accessat(
                            rustix::fs::CWD,
                            directory,
                            rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK,
                            rustix::fs::AtFlags::EACCESS,
                        )
                        .map_err(|_| InstallError::FilesystemPrivilege)?;
                        file.try_lock().map_err(|_| InstallError::Busy)?;
                    }
                    if !same_file::Handle::from_path(&options.filename)
                        .is_ok_and(|current| current == identity)
                    {
                        return Err(InstallError::Invalid.into());
                    }
                    (ConnectionConfig::sqlite(options.clone()), Some(file))
                }
                #[cfg(feature = "postgres")]
                Source::Postgres(options) => {
                    let db = options.database.as_deref();
                    if !valid_server(
                        &options.host,
                        options.port,
                        options.ssl_mode,
                        db,
                        &options.username,
                    ) || !valid_credentials(
                        options.password.as_deref(),
                        options.ssl_client_cert.is_some(),
                        options.ssl_client_key.is_some(),
                    ) || options.socket.is_some()
                        || options.options.is_some()
                        || matches!(db, Some("template0" | "template1"))
                        || self
                            .tenant_servers
                            .iter()
                            .any(|tenant| match &tenant.source {
                                Source::Postgres(other) => other.database.as_deref() == db,
                                Source::Url(_) => true,
                                _ => false,
                            })
                    {
                        return Err(InstallError::Invalid.into());
                    }
                    (ConnectionConfig::postgres(options.clone()), None)
                }
                #[cfg(feature = "mysql")]
                Source::MySql(options) | Source::MariaDb(options) => {
                    let db = options.database.as_deref();
                    if !valid_server(
                        &options.host,
                        options.port,
                        options.ssl_mode,
                        db,
                        &options.username,
                    ) || !valid_credentials(
                        options.password.as_deref(),
                        options.ssl_client_cert.is_some(),
                        options.ssl_client_key.is_some(),
                    ) || options.socket.is_some()
                        || options.enable_cleartext_plugin
                        || options.charset != "utf8mb4"
                        || db.is_some_and(|name| {
                            matches!(
                                name.to_ascii_lowercase().as_str(),
                                "mysql" | "information_schema" | "performance_schema" | "sys"
                            )
                        })
                        || self
                            .tenant_servers
                            .iter()
                            .any(|tenant| match &tenant.source {
                                Source::MySql(other) | Source::MariaDb(other) => {
                                    other.database.as_deref().zip(db).is_some_and(
                                        |(left, right)| left.eq_ignore_ascii_case(right),
                                    )
                                }
                                Source::Url(_) => true,
                                _ => false,
                            })
                    {
                        return Err(InstallError::Invalid.into());
                    }
                    let config = if matches!(&requested.source, Source::MariaDb(_)) {
                        ConnectionConfig::mariadb(options.clone())
                    } else {
                        ConnectionConfig::mysql(options.clone())
                    };
                    (config, None)
                }
                _ => return Err(InstallError::Invalid.into()),
            };
        connection.max_connections = 1;
        connection.acquire_timeout = Duration::from_secs(5).into();
        Ok((connection, lock))
    }

    async fn install(&self, requested: &ConnectionConfig, authority: &Authority) -> Result<()> {
        let (config, file_lock) = self.validate(requested, true)?;
        let native = async |tenancy: &super::TenancyConfig| {
            let mut settings = tenancy.clone();
            settings.installation = self.config.clone();
            Box::pin(settings.install_registry(&self.database, &self.base_path, authority)).await
        };
        // SQLite holds the exclusive file lock across the native transactions.
        // An additional read transaction here would block their commit.
        #[cfg(feature = "sqlite")]
        if let (Some(tenancy), Some(_)) = (&self.tenancy, &file_lock) {
            return native(tenancy).await;
        }
        let manager = DatabaseManager::new(&Database::default(), ".");
        let connection = manager
            .connect(config.clone())
            .map_err(|_| InstallError::Database)?;
        let result = connection
            .transaction(async |tx| {
                verify_target(tx, &config, file_lock.as_ref()).await?;
                let driver = tx.driver();
                match driver {
                    Driver::Postgres => {
                        if tx
                            .query("SELECT pg_catalog.pg_try_advisory_xact_lock(6217621609556)")
                            .scalar::<bool>()
                            .await?
                            != Some(true)
                        {
                            return Err(InstallError::Busy.into());
                        }
                    }
                    Driver::MySql | Driver::MariaDb => {
                        require_trigger_visibility(tx).await?;
                        if tx
                            .query("SELECT GET_LOCK('rust-tenancy-lab:central-schema', 0)")
                            .scalar::<i64>()
                            .await?
                            != Some(1)
                        {
                            return Err(InstallError::Busy.into());
                        }
                    }
                    Driver::Sqlite => {}
                }
                let result = if let Some(tenancy) = &self.tenancy {
                    native(tenancy).await
                } else {
                    upgrade(tx, &authority.verifier()).await
                };
                if matches!(driver, Driver::MySql | Driver::MariaDb) {
                    // Named locks survive implicit DDL commits. The pinned
                    // transaction session owns the lock, and closing its
                    // private pool also releases it after errors.
                    let released = tx
                        .query("SELECT RELEASE_LOCK('rust-tenancy-lab:central-schema')")
                        .scalar::<i64>()
                        .await;
                    if result.is_ok() && !matches!(released, Ok(Some(1))) {
                        return Err(InstallError::Change.into());
                    }
                }
                result
            })
            .await;
        connection.close().await;
        drop(file_lock);
        result.map_err(|error| {
            if error.downcast_ref::<InstallError>().is_some() {
                error
            } else {
                InstallError::Database.into()
            }
        })
    }
}

pub(crate) fn registry_target(
    requested: &ConnectionConfig,
    tenants: &[ConnectionConfig],
) -> Result<(ConnectionConfig, Option<File>)> {
    #[cfg(feature = "sqlite")]
    let mut files = Vec::new();
    for tenant in tenants {
        if tenant.read.is_some()
            || tenant.write.is_some()
            || matches!(tenant.source, Source::Url(_))
        {
            return Err(InstallError::Invalid.into());
        }
        #[cfg(feature = "sqlite")]
        if let Source::Sqlite(options) = &tenant.source {
            if !options.filename.is_absolute() {
                return Err(InstallError::Invalid.into());
            }
            files.push(options.filename.clone());
        }
        match (&requested.source, &tenant.source) {
            #[cfg(feature = "postgres")]
            (Source::Postgres(a), Source::Postgres(b)) if a.username == b.username => {
                return Err(InstallError::Invalid.into());
            }
            #[cfg(feature = "mysql")]
            (Source::MySql(a) | Source::MariaDb(a), Source::MySql(b) | Source::MariaDb(b))
                if a.username.eq_ignore_ascii_case(&b.username) =>
            {
                return Err(InstallError::Invalid.into());
            }
            _ => {}
        }
    }
    let installer = ConfiguredInstaller {
        tenancy: None,
        config: CentralTenancy::default(),
        database: Database::default(),
        settings: DatabaseSettings::default(),
        base_path: PathBuf::new(),
        #[cfg(feature = "sqlite")]
        tenant_files: files,
        tenant_servers: tenants.to_vec(),
    };
    let (config, file) = installer.validate(requested, false)?;
    #[cfg(feature = "sqlite")]
    if let (Source::Sqlite(options), Some(handle)) = (&config.source, &file) {
        use std::os::unix::fs::MetadataExt;
        let path = &options.filename;
        let parent = path.parent().ok_or(InstallError::Invalid)?;
        let metadata = handle.metadata()?;
        if path.canonicalize()? != *path
            || metadata.nlink() != 1
            || [metadata, parent.metadata()?]
                .iter()
                .any(|m| m.mode() & 0o077 != 0 || m.uid() != rustix::process::geteuid().as_raw())
        {
            return Err(InstallError::Invalid.into());
        }
    }
    Ok((config, file))
}

/// Diagnose a missing writer login or grants before creating the protection
/// directory. Native enrollment still runs its full least-privilege checks.
#[cfg(feature = "postgres")]
pub(super) async fn check_writer(
    writer: &ConnectionConfig,
    inventory: &[ConnectionConfig],
) -> Result<()> {
    let (config, _) = registry_target(writer, inventory)?;
    let connection = DatabaseManager::new(&Database::default(), ".").connect(config.clone())?;
    let result = connection
        .transaction(async |tx| {
            verify_target(tx, &config, None).await?;
            let granted = tx
                .query(
                    "SELECT
            NOT has_database_privilege(current_database(), 'TEMP,CREATE')
            AND NOT has_schema_privilege('public', 'CREATE')
            AND has_table_privilege('public.tenancy_meta', 'SELECT')
            AND has_column_privilege('public.tenancy_meta', 'serial', 'UPDATE')
            AND NOT has_table_privilege('public.tenancy_meta', 'INSERT,UPDATE,DELETE')
            AND NOT EXISTS (
                SELECT FROM unnest(ARRAY['tenants','domains','tenancy_native_leases',
                    'tenancy_native_pending','tenancy_native_maintenance','tenancy_native_receipts',
                    'tenancy_queue_dispatches','tenancy_queue_unique','tenancy_queue_steps',
                    'tenancy_sync_master','tenancy_sync_links','tenancy_sync_events',
                    'tenancy_sync_claims','tenancy_sync_failures']) AS t(tab)
                CROSS JOIN unnest(ARRAY['SELECT','INSERT','UPDATE','DELETE']) AS p(priv)
                WHERE NOT has_table_privilege('public.' || tab, priv)
            )",
                )
                .scalar::<bool>()
                .await?;
            if granted != Some(true) {
                return Err(InstallError::Writer.into());
            }
            Ok(())
        })
        .await;
    connection.close().await;
    result
}

pub(crate) async fn verify_target(
    tx: &mut Transaction<'_>,
    config: &ConnectionConfig,
    _file_lock: Option<&File>,
) -> Result<()> {
    let matches = match &config.source {
        #[cfg(feature = "sqlite")]
        Source::Sqlite(_) if tx.driver() == Driver::Sqlite => {
            let path = tx
                .query("SELECT file FROM pragma_database_list WHERE name = 'main'")
                .scalar::<String>()
                .await?;
            match (path, _file_lock) {
                (Some(path), Some(file)) => {
                    same_file::Handle::from_path(path).map_err(|_| InstallError::Invalid)?
                        == same_file::Handle::from_file(
                            file.try_clone().map_err(|_| InstallError::Invalid)?,
                        )
                        .map_err(|_| InstallError::Invalid)?
                }
                _ => false,
            }
        }
        #[cfg(feature = "postgres")]
        Source::Postgres(options) if tx.driver() == Driver::Postgres => {
            let name = tx
                .query("SELECT pg_catalog.current_database()")
                .scalar::<String>()
                .await?;
            let user = tx
                .query("SELECT current_user::text")
                .scalar::<String>()
                .await?;
            if name.as_deref() != options.database.as_deref()
                || user.as_deref() != Some(options.username.as_str())
            {
                return Err(InstallError::Invalid.into());
            }
            if tx
                .query("SELECT pg_catalog.has_schema_privilege(current_user, 'public', 'USAGE')")
                .scalar::<bool>()
                .await?
                != Some(true)
            {
                return Err(InstallError::SchemaUsage.into());
            }
            tx.query("SET LOCAL search_path TO public")
                .statement()
                .await?;
            let schema = tx
                .query("SELECT pg_catalog.current_schema()::text")
                .scalar::<String>()
                .await?;
            name.as_deref() == options.database.as_deref()
                && user.as_deref() == Some(options.username.as_str())
                && schema.as_deref() == Some("public")
        }
        #[cfg(feature = "mysql")]
        Source::MySql(options) | Source::MariaDb(options) => {
            let name = tx.query("SELECT DATABASE()").scalar::<String>().await?;
            let user = tx
                .query("SELECT SUBSTRING_INDEX(CURRENT_USER(), '@', 1)")
                .scalar::<String>()
                .await?;
            let version = tx.query("SELECT VERSION()").scalar::<String>().await?;
            name.as_deref() == options.database.as_deref()
                && user.as_deref() == Some(options.username.as_str())
                && version.is_some_and(|version| {
                    version.contains("MariaDB") == matches!(&config.source, Source::MariaDb(_))
                })
                && tx.driver()
                    == if matches!(&config.source, Source::MariaDb(_)) {
                        Driver::MariaDb
                    } else {
                        Driver::MySql
                    }
        }
        _ => false,
    };
    if !matches {
        return Err(InstallError::Invalid.into());
    }
    Ok(())
}

async fn inspect(tx: &mut Transaction<'_>) -> Result<Layout> {
    let driver = tx.driver();
    if !tx.schema().has_table(TABLE).await? {
        if tx.schema().has_view(TABLE).await? {
            return Err(InstallError::Layout.into());
        }
        return Ok(Layout::Absent);
    }
    let columns = tx.schema().columns(TABLE).await?;
    let indexes = tx.schema().indexes(TABLE).await?;
    let (binary, text) = match driver {
        Driver::Sqlite => ("blob", "text"),
        Driver::Postgres => ("bytea", "text"),
        Driver::MySql | Driver::MariaDb => ("varbinary(512)", "longtext"),
    };
    if indexes.len() != 1
        || !indexes[0].primary
        || !indexes[0].unique
        || indexes[0].columns != ["tenant_id"]
        || !tx.schema().foreign_keys(TABLE).await?.is_empty()
        || columns.iter().any(|column| {
            column.auto_increment
                || column.default.is_some()
                || if column.name == "tenant_id" {
                    column.nullable || !column.type_name.eq_ignore_ascii_case(binary)
                } else {
                    !column.nullable || !column.type_name.eq_ignore_ascii_case(text)
                }
        })
    {
        return Err(InstallError::Layout.into());
    }
    // Reject foreign table kinds, extra constraints, generated columns and
    // triggers before treating a matching column list as a package layout.
    let valid = match driver {
        Driver::Sqlite => {
            let definition = tx.query("SELECT sql FROM sqlite_schema WHERE type='table' AND name='tenancy_fields'")
                .scalar::<String>().await?.ok_or(InstallError::Layout)?;
            let unsupported = definition.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                .any(|token| matches!(token.to_ascii_lowercase().as_str(),
                    "check" | "collate" | "references" | "generated" | "unique" | "conflict"));
            !unsupported && tx.query(
                "SELECT count(*) FROM pragma_table_list WHERE schema='main' AND name='tenancy_fields' AND type='table' AND wr=0 AND strict=0",
            ).scalar::<i64>().await? == Some(1)
                && tx.query("SELECT count(*) FROM pragma_table_xinfo('tenancy_fields') WHERE hidden != 0")
                    .scalar::<i64>().await? == Some(0)
                && tx.query("SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name='tenancy_fields'")
                    .scalar::<i64>().await? == Some(0)
        }
        Driver::Postgres => tx.query(
            "SELECT count(*) FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND c.relname='tenancy_fields' AND c.relkind='r' AND NOT c.relispartition AND NOT c.relrowsecurity",
        ).scalar::<i64>().await? == Some(1)
            && tx.query("SELECT count(*) FROM pg_catalog.pg_trigger WHERE tgrelid='public.tenancy_fields'::regclass AND NOT tgisinternal")
                .scalar::<i64>().await? == Some(0)
            && tx.query("SELECT count(*) FROM pg_catalog.pg_rewrite WHERE ev_class='public.tenancy_fields'::regclass")
                .scalar::<i64>().await? == Some(0)
            && tx.query("SELECT count(*) FROM pg_catalog.pg_constraint WHERE conrelid='public.tenancy_fields'::regclass AND contype NOT IN ('p','n')")
                .scalar::<i64>().await? == Some(0)
            && tx.query("SELECT count(*) FROM pg_catalog.pg_attribute WHERE attrelid='public.tenancy_fields'::regclass AND attgenerated <> ''")
                .scalar::<i64>().await? == Some(0)
            && tx.query("SELECT count(*) FROM pg_catalog.pg_inherits WHERE inhrelid='public.tenancy_fields'::regclass OR inhparent='public.tenancy_fields'::regclass")
                .scalar::<i64>().await? == Some(0),
        Driver::MySql | Driver::MariaDb => tx.query(
            "SELECT count(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='tenancy_fields' AND TABLE_TYPE='BASE TABLE' AND ENGINE='InnoDB'",
        ).scalar::<i64>().await? == Some(1)
            && tx.query("SELECT count(*) FROM information_schema.STATISTICS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='tenancy_fields' AND INDEX_NAME='PRIMARY' AND SUB_PART IS NOT NULL")
                .scalar::<i64>().await? == Some(0)
            && tx.query("SELECT count(*) FROM information_schema.TRIGGERS WHERE EVENT_OBJECT_SCHEMA=DATABASE() AND EVENT_OBJECT_TABLE='tenancy_fields'")
                .scalar::<i64>().await? == Some(0)
            && tx.query("SELECT count(*) FROM information_schema.TABLE_CONSTRAINTS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='tenancy_fields' AND CONSTRAINT_TYPE <> 'PRIMARY KEY'")
                .scalar::<i64>().await? == Some(0)
            && tx.query("SELECT count(*) FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='tenancy_fields' AND EXTRA LIKE '%GENERATED%'")
                .scalar::<i64>().await? == Some(0),
    };
    if !valid {
        return Err(InstallError::Layout.into());
    }
    let names: Vec<_> = columns.iter().map(|column| column.name.as_str()).collect();
    match names.as_slice() {
        ["tenant_id", "attributes"] => Ok(Layout::AttributesV1),
        ["tenant_id", "attributes", "credential_ref"] => Ok(Layout::CurrentV2),
        _ => Err(InstallError::Layout.into()),
    }
}

// Trigger metadata is filtered by privilege. Require a direct grant that
// covers the whole database, including installations where the table is absent.
pub(crate) async fn require_trigger_visibility(tx: &mut Transaction<'_>) -> Result<()> {
    let database = tx
        .query("SELECT DATABASE()")
        .scalar::<String>()
        .await?
        .ok_or(InstallError::Invalid)?;
    if !mysql_direct_privilege(tx, &database, None, "TRIGGER").await? {
        return Err(InstallError::TriggerVisibility.into());
    }
    Ok(())
}

async fn upgrade(tx: &mut Transaction<'_>, verifier: &AuthorityVerifier) -> Result<()> {
    verifier.require_central()?;
    let mut layout = inspect(tx).await?;
    // Check the entire pending upgrade before its first DDL statement:
    // MySQL/MariaDB can implicitly commit the CREATE even if ALTER fails.
    match tx.driver() {
        Driver::Postgres if layout == Layout::AttributesV1 => {
            if tx.query("SELECT pg_catalog.pg_has_role(current_user, relowner, 'USAGE') FROM pg_catalog.pg_class WHERE oid='public.tenancy_fields'::regclass")
                .scalar::<bool>().await? != Some(true) {
                return Err(InstallError::TableOwnership.into());
            }
        }
        Driver::Postgres if layout == Layout::Absent => {
            if tx.query("SELECT pg_catalog.has_schema_privilege(current_user, 'public', 'CREATE')")
                .scalar::<bool>().await? != Some(true) {
                return Err(InstallError::CreatePrivilege.into());
            }
        }
        Driver::MySql | Driver::MariaDb if layout != Layout::CurrentV2 => {
            let database = tx.query("SELECT DATABASE()").scalar::<String>().await?
                .ok_or(InstallError::Invalid)?;
            if !mysql_direct_privilege(tx, &database, Some(TABLE), "CREATE").await? {
                return Err(InstallError::CreatePrivilege.into());
            }
            for privilege in ["ALTER", "INSERT"] {
                if !mysql_direct_privilege(tx, &database, Some(TABLE), privilege).await? {
                    return Err(InstallError::AlterPrivilege.into());
                }
            }
        }
        _ => {}
    }
    for step in [
        Migration::CreateAttributes,
        Migration::AddCredentialReference,
    ] {
        if layout == step.before() {
            verifier.require_central()?;
            step.execute(verifier, tx.schema())
                .await
                .map_err(|_| InstallError::Change)?;
            layout = inspect(tx).await?;
            if layout != step.after() {
                return Err(InstallError::Layout.into());
            }
        }
    }
    verifier.require_central()?;
    Ok(())
}

/// Conservative proof of a direct grant on the exact database/table or at
/// global scope. Do not infer privileges from a role name, grant them, or
/// assume the caller can use an unrelated database's grants.
pub(crate) async fn mysql_direct_privilege(
    tx: &mut Transaction<'_>,
    database: &str,
    table: Option<&str>,
    privilege: &str,
) -> Result<bool> {
    // MySQL's USER_PRIVILEGES omits schema restrictions. With partial
    // revokes enabled, only accept explicit schema or table grants.
    let global = tx.driver() != Driver::MySql
        || tx
            .query("SELECT CAST(@@GLOBAL.partial_revokes AS SIGNED)")
            .scalar::<i64>()
            .await?
            == Some(0);
    let count = tx.query(
        "SELECT CAST(COUNT(*) AS SIGNED) FROM (
            SELECT GRANTEE FROM information_schema.USER_PRIVILEGES WHERE PRIVILEGE_TYPE=? AND ?
            UNION ALL
            SELECT GRANTEE FROM information_schema.SCHEMA_PRIVILEGES WHERE PRIVILEGE_TYPE=? AND TABLE_SCHEMA=?
            UNION ALL
            SELECT GRANTEE FROM information_schema.TABLE_PRIVILEGES WHERE PRIVILEGE_TYPE=? AND TABLE_SCHEMA=? AND TABLE_NAME=?
        ) AS direct_grants WHERE GRANTEE=CONCAT(QUOTE(SUBSTRING_INDEX(CURRENT_USER(), '@', 1)), '@',
                                                QUOTE(SUBSTRING_INDEX(CURRENT_USER(), '@', -1)))"
    )
        .bind(privilege).bind(global).bind(privilege).bind(database)
        .bind(privilege).bind(database).bind(table.unwrap_or(""))
        .scalar::<i64>().await?;
    Ok(count.is_some_and(|n| n > 0))
}
