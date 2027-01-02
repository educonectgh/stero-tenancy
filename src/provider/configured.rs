//! Application-wide configuration and explicit, typed service registration.
//! A selected facility must have a matching registered implementation. The
//! package never treats a configuration setting as an authorization grant.

use super::{CentralSchema, DatabaseAdapter, Tenancy, TenancyConsoleProvider, TenancyProfile};
use crate::{
    Authority, AuthorityVerifier, ScopeError,
    identification::{self, Directory, Gateway, Ingress, Policy},
    lifecycle::Pipeline,
    persistent_registry::native::{NativeProtection, NativeRegistry, StoreFormat},
};
use laravel::{
    config::database::{ConnectionConfig, Database, Source},
    container::{Container, Registrar},
    foundation::{Providers, ServiceProvider},
};
use std::{collections::HashSet, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseStrategy {
    Dedicated,
    PostgresSchema,
    SharedPostgresRows,
}

/// Central and tenant connection names refer to the application's native
/// database configuration; credentials stay in its protected configuration.
/// Database factories consume these settings. A report-only host need not
/// construct a provisioner or grant administrative access.
#[derive(Clone)]
pub struct DatabaseSettings {
    pub central_connection: Option<String>,
    /// Optional check of the central engine, independently of the tenant
    /// engine. None accepts the resolved native central connection's driver.
    pub central_adapter: Option<DatabaseAdapter>,
    pub tenant_template: Option<String>,
    pub strategy: DatabaseStrategy,
    pub prefix: String,
    pub suffix: String,
}

impl Default for DatabaseSettings {
    fn default() -> Self {
        Self {
            central_connection: None,
            central_adapter: None,
            tenant_template: None,
            strategy: DatabaseStrategy::Dedicated,
            prefix: "tenant_".into(),
            suffix: String::new(),
        }
    }
}

/// The host chooses an implementation for each enabled capability. Register
/// typed constructors in the application provider; additional implementation
/// settings can be ordinary Laravel configuration sections in tenancy.rs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Facility {
    CentralRegistry,
    Database,
    Routes,
    Bootstrapper,
    Lifecycle,
    Fleet,
    Pending,
    Cache,
    Redis,
    Filesystem,
    Sessions,
    Queue,
    TenantPreferences,
    Mail,
    Urls,
    Logging,
    Broadcasting,
    Search,
    ResourceSync,
    Impersonation,
    Authentication,
    Monitoring,
    Frontend,
    Feature,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Selection {
    pub facility: Facility,
    pub implementation: String,
}

impl Selection {
    pub fn new(facility: Facility, implementation: impl Into<String>) -> Self {
        Self {
            facility,
            implementation: implementation.into(),
        }
    }
}

/// Application tenancy settings. Defaults grant no access, register no
/// middleware and run no migrations. Use [Self::uuid] with the published models.
#[derive(Clone)]
pub struct TenancyConfig {
    /// Project-relative directory used by tenancy:make-migration.
    pub tenant_migrations_path: String,
    /// Explicit operator grants and trusted, already provisioned allocations.
    pub migrations: super::MigrationSettings,
    /// Private, persistent directory shared by all cooperating local processes.
    pub protection_directory: std::path::PathBuf,
    /// Named restricted Laravel connection for a server-backed registry.
    pub writer_connection: Option<String>,
    pub identity: TenancyProfile,
    pub database: DatabaseSettings,
    /// Optional operator access for the separate central schema command.
    pub installation: super::CentralTenancy,
    pub identification: Option<identification::Config>,
    pub reports: Tenancy,
    /// Ordered, explicitly enabled service/behavior implementations.
    pub extensions: Vec<Selection>,
}

impl Tenancy {
    pub(super) fn validate_adapter(&self, adapter: DatabaseAdapter) -> laravel::Result<()> {
        if adapter != DatabaseAdapter::Sqlite && !self.tenants.is_empty() {
            return Err(invalid(
                "SQLite report paths conflict with the selected adapter",
            ));
        }
        for (_, connection) in &self.servers {
            if adapter == DatabaseAdapter::Sqlite {
                return Err(invalid("server report bindings conflict with SQLite"));
            }
            adapter.validate_connection(connection)?;
        }
        Ok(())
    }
}

impl TenancyConfig {
    /// Bind the generated UUID models with UUIDv7 allocation and dedicated
    /// tenant databases. Laravel supplies the central connection separately.
    pub fn uuid<M, D>(adapter: DatabaseAdapter) -> Self
    where
        M: crate::TenantModel<Key = laravel::str::Uuid> + 'static,
        D: crate::TenantDomain<Key = laravel::str::Uuid> + 'static,
    {
        Self::new(TenancyProfile::new::<M, D>(
            adapter,
            crate::TenantKeyKind::Uuid,
            super::IdGeneration::Builtin(crate::persistent_registry::BuiltinIdGenerator::UuidV7),
        ))
    }

    /// Use a custom key, namespace or generation policy.
    pub fn new(identity: TenancyProfile) -> Self {
        Self {
            tenant_migrations_path: "database/migrations/tenant".into(),
            migrations: Default::default(),
            protection_directory: "storage/tenancy".into(),
            writer_connection: None,
            identity,
            database: DatabaseSettings::default(),
            installation: Default::default(),
            identification: None,
            reports: Tenancy::default(),
            extensions: vec![],
        }
    }

    pub fn enabled(&self, facility: Facility) -> bool {
        self.extensions
            .iter()
            .any(|entry| entry.facility == facility)
    }

    pub(super) async fn install_registry(
        &self,
        database: &Database,
        base: &std::path::Path,
        authority: &Authority,
    ) -> laravel::Result<()> {
        use super::central::InstallError;
        self.registry(database, base, true, authority)
            .await
            .map(drop)
            .map_err(|error| {
                if error.is::<InstallError>() {
                    error
                } else {
                    InstallError::Recovery.into()
                }
            })
    }

    /// Open the enrolled store without creating files, migrations or credentials.
    pub async fn open_registry(
        &self,
        database: &Database,
        base: &std::path::Path,
    ) -> laravel::Result<crate::durable::NativeAdmission> {
        self.registry(database, base, false, &Authority::new())
            .await
    }

    async fn registry(
        &self,
        database: &Database,
        base: &std::path::Path,
        initialize: bool,
        issuer: &Authority,
    ) -> laravel::Result<crate::durable::NativeAdmission> {
        use super::central::InstallError;
        self.validate_database_connections_at(database, Some(&self.installation), base)?;
        let central = self
            .installation
            .resolve_connection(database, &self.database, base)?;
        let writer = self
            .writer_connection
            .as_ref()
            .map(|name| {
                let writer = database.connections.get(name).ok_or(InstallError::Writer)?;
                let writer = super::central_source::normalize(writer, Some(base))
                    .map_err(|_| InstallError::Writer)?;
                if !super::central_source::same_target(&central.source, &writer.source) {
                    return Err(InstallError::Writer);
                }
                Ok::<_, InstallError>(writer)
            })
            .transpose()?;
        if DatabaseAdapter::from_source(&central.source) != Some(DatabaseAdapter::Sqlite)
            && writer.is_none()
        {
            if initialize || self.enabled(Facility::Fleet) {
                return Err(InstallError::Writer.into());
            }
            return Err(invalid(
                "configure tenancy.writer_connection for the restricted central writer",
            ));
        }
        let path = base.join(&self.protection_directory);
        let mut inventory: Vec<_> = self
            .reports
            .servers
            .iter()
            .map(|(_, db)| db.clone())
            .collect();
        if let Some(template) = &self.database.tenant_template {
            inventory.push(database.connections[template].clone());
        }
        let exists = path.try_exists().map_err(|_| InstallError::Recovery)?;
        if !initialize && !exists {
            return Err(InstallError::Enrollment.into());
        }
        let initialize = initialize && !exists;
        let protection = if initialize {
            NativeRegistry::check_fresh(&central, &inventory).await?;
            #[cfg(feature = "postgres")]
            if let Some(writer) = &writer
                && matches!(central.source, Source::Postgres(_))
            {
                super::central::check_writer(writer, &inventory)
                    .await
                    .map_err(|_| InstallError::Writer)?;
            }
            NativeProtection::provision(&path, writer)?
        } else {
            NativeProtection::load(&path, writer).map_err(|_| InstallError::Recovery)?
        };
        crate::run_central(issuer.grant_central()?, async {
            let store = if initialize {
                StoreFormat::Admission
                    .initialize(&protection, &issuer.verifier(), &central, &inventory)
                    .await?
            } else {
                StoreFormat::Admission
                    .open(&protection, &issuer.verifier(), &central, &inventory)
                    .await?
            };
            for row in store.list().await? {
                if row.is_active() {
                    self.identity.checked_id(row.tenant_id().clone())?;
                    issuer.activate(row.tenant_id())?;
                }
            }
            crate::durable::NativeAdmission::new(issuer.clone(), Arc::new(store))
        })
        .await?
    }

    pub fn validate(&self) -> laravel::Result<()> {
        let adapter = self.identity.database_adapter()?;
        let mut selected = HashSet::new();
        let mut single = HashSet::new();
        for entry in &self.extensions {
            if !label(&entry.implementation) || !selected.insert(entry) {
                return Err(invalid(
                    "invalid or duplicate tenancy implementation selection",
                ));
            }
            if !matches!(entry.facility, Facility::Bootstrapper | Facility::Feature)
                && !single.insert(entry.facility)
            {
                return Err(invalid(
                    "select only one implementation for each tenancy facility",
                ));
            }
        }
        if self.database.strategy != DatabaseStrategy::Dedicated
            && (adapter != DatabaseAdapter::Postgres || !self.enabled(Facility::Database))
        {
            return Err(invalid(
                "shared PostgreSQL strategy requires a configured PostgreSQL database implementation",
            ));
        }
        if self.database.strategy != DatabaseStrategy::Dedicated
            && (!self.reports.tenants.is_empty() || !self.reports.servers.is_empty())
        {
            return Err(invalid(
                "static report bindings require dedicated databases",
            ));
        }
        if self
            .database
            .central_connection
            .as_deref()
            .is_some_and(str::is_empty)
            || self
                .database
                .tenant_template
                .as_deref()
                .is_some_and(str::is_empty)
            || self.database.central_connection.is_some()
                && self.database.central_connection == self.database.tenant_template
            || !self
                .database
                .prefix
                .bytes()
                .chain(self.database.suffix.bytes())
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(invalid(
                "invalid or overlapping central and tenant connection settings",
            ));
        }
        if self
            .database
            .central_adapter
            .is_some_and(|driver| !driver.is_available())
        {
            return Err(invalid(
                "central database adapter is unavailable; enable its Cargo driver feature",
            ));
        }
        if self.database.tenant_template.is_some() && !self.enabled(Facility::Database) {
            return Err(invalid(
                "tenant template requires a registered database implementation",
            ));
        }
        if let Some(config) = &self.identification {
            config.validate().map_err(|_| invalid("invalid tenancy identification settings: check allowed hosts, route paths and resolvers"))?;
        }
        if self.enabled(Facility::Routes) && self.identification.is_none() {
            return Err(invalid("tenant routes require authorized identification"));
        }
        if self.enabled(Facility::Redis) && !cfg!(feature = "redis") {
            return Err(invalid("enable the redis Cargo feature for Redis tenancy"));
        }
        self.reports.validate_adapter(adapter)
    }

    /// Validate actual typed Laravel connection definitions, without opening
    /// a connection or granting access. Factories must still verify physical
    /// database identity and isolation (distinct names do not prove that).
    pub fn validate_database_connections(&self, database: &Database) -> laravel::Result<()> {
        let base = std::env::current_dir()?;
        self.validate_database_connections_at(database, Some(&self.installation), &base)
    }

    fn validate_database_connections_at(
        &self,
        database: &Database,
        central: Option<&super::CentralTenancy>,
        base: &std::path::Path,
    ) -> laravel::Result<()> {
        self.validate()?;
        if self.database.central_connection.is_some()
            || self.database.central_adapter.is_some()
            || central.is_some_and(super::CentralTenancy::is_configured)
        {
            let default = super::CentralTenancy::default();
            let connection =
                central
                    .unwrap_or(&default)
                    .resolve_connection(database, &self.database, base)?;
            validate_named_source(&connection)?;
            let template = self
                .database
                .tenant_template
                .as_ref()
                .and_then(|name| database.connections.get(name));
            reject_report_overlap(&connection, &self.reports)?;
            if template.is_some_and(|tenant| overlaps(&connection.source, &tenant.source)) {
                return Err(overlapping_databases());
            }
        }
        if let Some(name) = &self.database.tenant_template {
            let connection = database.connections.get(name).ok_or_else(|| {
                invalid("tenant_template is not defined in Laravel's database configuration")
            })?;
            self.identity.database_adapter()?.validate_connection(connection)
                .map_err(|_| invalid("tenant template does not match the configured tenant adapter; use a typed connection and enable its driver feature"))?;
            validate_named_source(connection)?;
        }
        Ok(())
    }

    pub(super) fn validate_host_database(
        &self,
        database: Option<&Database>,
        central: Option<&super::CentralTenancy>,
        base: &std::path::Path,
    ) -> laravel::Result<()> {
        if self.database.central_connection.is_some()
            || self.database.central_adapter.is_some()
            || self.database.tenant_template.is_some()
            || central
                .is_some_and(|operator| operator.connection.is_none() && operator.is_configured())
        {
            let database = database.ok_or_else(|| invalid("define named connections in Laravel's database configuration before enabling tenancy database settings"))?;
            self.validate_database_connections_at(database, central, base)
        } else {
            self.validate()
        }
    }
}

fn validate_named_source(connection: &ConnectionConfig) -> laravel::Result<()> {
    if connection.read.is_some() || connection.write.is_some() || !connection.init_sql.is_empty() {
        return Err(invalid(
            "named tenancy connections require a direct source without endpoint overrides or initialization SQL",
        ));
    }
    #[cfg(feature = "sqlite")]
    if matches!(&connection.source, Source::Sqlite(options) if !options.filename.is_absolute() || options.in_memory || options.vfs.is_some())
    {
        return Err(invalid(
            "named SQLite tenancy connections require an absolute file path and the default VFS",
        ));
    }
    if DatabaseAdapter::from_source(&connection.source).is_none() {
        return Err(invalid(
            "named tenancy connections require a typed source with an enabled database driver",
        ));
    }
    Ok(())
}

#[cfg(feature = "sqlite")]
fn sqlite_overlap(central: &std::path::Path, tenant: &std::path::Path) -> bool {
    // An inaccessible or missing file cannot establish separate ownership.
    central == tenant || same_file::is_same_file(central, tenant).unwrap_or(true)
}

pub(super) fn reject_report_overlap(
    central: &ConnectionConfig,
    reports: &Tenancy,
) -> laravel::Result<()> {
    if reports
        .servers
        .iter()
        .any(|(_, tenant)| overlaps(&central.source, &tenant.source))
    {
        return Err(overlapping_databases());
    }
    #[cfg(feature = "sqlite")]
    if matches!(&central.source, Source::Sqlite(options) if reports.tenants.iter()
        .any(|(_, path)| sqlite_overlap(&options.filename, path)))
    {
        return Err(overlapping_databases());
    }
    Ok(())
}

fn overlapping_databases() -> laravel::Error {
    invalid("central and tenant connections may identify the same database")
}

fn overlaps(central: &Source, tenant: &Source) -> bool {
    match (central, tenant) {
        #[cfg(feature = "sqlite")]
        (Source::Sqlite(central), Source::Sqlite(tenant)) => {
            sqlite_overlap(&central.filename, &tenant.filename)
        }
        // Host names, ports and users can alias the same server. Reject equal
        // database names within each compatible engine family conservatively.
        #[cfg(feature = "postgres")]
        (Source::Postgres(central), Source::Postgres(tenant)) => {
            central.database.is_none()
                || tenant.database.is_none()
                || central.database == tenant.database
        }
        #[cfg(feature = "mysql")]
        (
            Source::MySql(central) | Source::MariaDb(central),
            Source::MySql(tenant) | Source::MariaDb(tenant),
        ) => central
            .database
            .as_deref()
            .zip(tenant.database.as_deref())
            .is_none_or(|(central, tenant)| central.eq_ignore_ascii_case(tenant)),
        _ => false,
    }
}

type Factory = dyn Fn(&mut Registrar, &TenancyConfig) -> laravel::Result<()> + Send + Sync;
struct Extension {
    selection: Selection,
    register: Box<Factory>,
}

/// Register once in the application's provider list. Registration
/// occurs only after the entire configuration and factory list are checked.
/// Register service constructors in extension callbacks. Run migrations separately.
///
/// ```compile_fail
/// use stero_tenancy::ConfiguredTenancyProvider;
/// let activate = ConfiguredTenancyProvider::native;
/// ```
#[derive(Default)]
pub struct ConfiguredTenancyProvider {
    pub(super) native: Option<crate::durable::NativeAdmission>,
    extensions: Vec<Extension>,
    ingress: Vec<Box<Factory>>,
    installer: Option<super::Installer>,
}

struct RegistrationResult(Option<String>);

#[derive(Default)]
struct ConfiguredProviderRegistered(bool);

impl ConfiguredTenancyProvider {
    /// Register application services against one already-opened registry.
    pub fn from_registry(registry: crate::durable::NativeAdmission) -> Self {
        Self {
            native: Some(registry),
            ..Self::default()
        }
    }

    /// Register trusted operator commands without publishing an issuer in the container.
    pub fn fleet<F, Fut>(self, name: &str, factory: F) -> Self
    where
        F: Fn(crate::TenancyManager) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = laravel::Result<crate::durable::console::FleetConsole>>
            + Send
            + 'static,
    {
        let factory = Arc::new(factory);
        self.extension(Facility::Fleet, name, move |app, _| {
            let factory = factory.clone();
            app.singleton(move |app| {
                let factory = factory.clone();
                async move {
                    let registry = app.resolve::<super::run::OpenRegistry>().await?;
                    factory(registry.0.clone()).await
                }
            });
            Ok(())
        })
    }
    /// Bind tenant migrations lazily against the configured application's registry.
    /// Select the matching Fleet implementation in TenancyConfig. The application
    /// supplies trusted revisions and stable operation IDs for retries.
    pub fn tenant_migrations<P, F, Fut>(
        self,
        name: &str,
        operator: Arc<dyn crate::durable::console::Operator>,
        targets: F,
        migrations: crate::database::maintenance::TenantMigrations,
        backend: impl Fn(&crate::TenancyManager, &crate::TenantId) -> laravel::Result<P>
        + Send
        + Sync
        + 'static,
    ) -> Self
    where
        P: crate::persistent_registry::fleet::NativeMaintenance,
        F: Fn(crate::TenancyManager) -> Fut + Send + Sync + 'static,
        Fut: Future<
                Output = laravel::Result<
                    Vec<(
                        crate::persistent_registry::RegistryRevision,
                        laravel::str::Uuid,
                    )>,
                >,
            > + Send
            + 'static,
    {
        let migrations = Arc::new(migrations);
        let backend = Arc::new(backend);
        self.fleet(name, move |manager| {
            let targets = targets(manager.clone());
            let operator = operator.clone();
            let migrations = migrations.clone();
            let backend = backend.clone();
            async move {
                crate::durable::console::FleetConsole::native_migrations(
                    manager,
                    operator,
                    targets.await?,
                    migrations,
                    move |manager, id| backend(manager, id),
                )
            }
        })
    }

    /// Supply the existing explicitly authorized schema adapter without
    /// registering a second console provider. This does not issue a grant.
    #[must_use]
    pub fn with_schema(mut self, verifier: AuthorityVerifier, schema: impl CentralSchema) -> Self {
        self.installer = Some(super::Installer::new(verifier, schema));
        self
    }

    #[must_use]
    pub fn extension(
        mut self,
        facility: Facility,
        name: impl Into<String>,
        register: impl Fn(&mut Registrar, &TenancyConfig) -> laravel::Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.extensions.push(Extension {
            selection: Selection::new(facility, name),
            register: Box::new(register),
        });
        self
    }

    /// Configure the actual early gateway using the application's trusted
    /// directory, policy, issuer and execution-local pipeline factory.
    /// Configure exactly one gateway. A matching domain identifies a
    /// candidate. The policy must authorize the caller separately.
    ///
    /// ```
    /// use stero_tenancy::{ConfiguredTenancyProvider, TenancyConfig,
    ///     identification::{Config, Host, Mode, Route}};
    ///
    /// fn routes(settings: &mut TenancyConfig) {
    ///     settings.identification = Some(Config {
    ///         central: vec!["central.test".into()],
    ///         routes: vec![Route::new("/orders", Mode::Tenant, Host::Domain)],
    ///         ..Default::default()
    ///     });
    /// }
    /// ```
    #[must_use]
    fn gateway<D: Directory, P: Policy>(
        mut self,
        factory: impl Fn(&TenancyConfig) -> laravel::Result<(Authority, D, P, Pipeline)>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let native = self.native.clone();
        let register = move |app: &mut Registrar, settings: &TenancyConfig| {
            let config = settings.identification.clone().ok_or(ScopeError::Missing)?;
            let (issuer, directory, policy, pipeline) = factory(settings)?;
            let gateway = Gateway::new(issuer, directory, policy, config, pipeline)
                .map_err(|_| ScopeError::Conflict)?;
            let gateway = gateway
                .with_admission(native.as_ref().ok_or(ScopeError::Missing)?)
                .map_err(|_| ScopeError::Conflict)?;
            app.middleware().prepend(Ingress(Arc::new(gateway)));
            Ok(())
        };
        self.ingress.push(Box::new(register));
        self
    }

    // Keep the issuer out of Laravel's general-purpose container.
    #[cfg(all(test, feature = "sqlite"))]
    pub(crate) async fn native(
        protection: &NativeProtection,
        central: &ConnectionConfig,
        inventory: &[ConnectionConfig],
        tenants: &[crate::TenantId],
    ) -> laravel::Result<Self> {
        let issuer = Authority::new();
        crate::run_central(issuer.grant_central()?, async {
            let registry = Arc::new(
                StoreFormat::Admission
                    .open(protection, &issuer.verifier(), central, inventory)
                    .await?,
            );
            // Trust only the explicitly enrolled, active subset. Membership and
            // command permissions still have to be established at dispatch.
            for id in tenants {
                registry
                    .get(id)
                    .await?
                    .filter(|row| row.is_active())
                    .ok_or(ScopeError::Conflict)?;
                issuer.activate(id)?;
            }
            let admission = crate::durable::NativeAdmission::new(issuer.clone(), registry)?;
            Ok(Self {
                native: Some(admission),
                ..Self::default()
            })
        })
        .await?
    }

    #[allow(dead_code)]
    pub(crate) fn native_fleet<P: crate::persistent_registry::fleet::NativeMaintenance>(
        self,
        name: &str,
        operator: Arc<dyn crate::durable::console::Operator>,
        targets: Vec<(
            crate::persistent_registry::RegistryRevision,
            laravel::str::Uuid,
        )>,
        migrations: crate::database::maintenance::TenantMigrations,
        backend: impl Fn(&crate::durable::NativeAdmission, &crate::TenantId) -> laravel::Result<P>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let native = self.native.clone();
        let backend = Arc::new(backend);
        let migrations = Arc::new(migrations);
        self.extension(Facility::Fleet, name, move |app, _| {
            let backend = backend.clone();
            let service = crate::durable::console::FleetConsole::native_migrations(
                native.clone().ok_or(ScopeError::Missing)?,
                operator.clone(),
                targets.clone(),
                migrations.clone(),
                move |admission, id| backend(admission, id),
            )?;
            app.instance(service);
            Ok(())
        })
    }

    /// Bind only the requested adapters to this provider's protected store.
    /// Sessions use the same fenced store, even if cache access is disabled.
    #[cfg(unix)]
    pub async fn tenant_resources(
        self,
        name: &str,
        cache: bool,
        disk_root: Option<&std::path::Path>,
        session: Option<(laravel::crypt::Encrypter, std::time::Duration)>,
    ) -> laravel::Result<Self> {
        let manager = self.native.as_ref().ok_or(ScopeError::Missing)?;
        let services = manager
            .central(async {
                super::installed::Services::resources(manager, name, cache, disk_root, session)
            })
            .await?;
        let mut provider = self;
        if let Some(store) = services.store {
            provider = provider.extension(Facility::Cache, name, move |app, _| {
                app.instance(store.clone());
                Ok(())
            });
        }
        if let Some(disk) = services.disk {
            provider = provider.extension(Facility::Filesystem, name, move |app, _| {
                app.instance(disk.clone());
                Ok(())
            });
        }
        if let Some(sessions) = services.sessions {
            provider = provider.extension(Facility::Sessions, name, move |app, _| {
                app.instance(sessions.clone());
                Ok(())
            });
        }
        Ok(provider)
    }

    pub async fn resources(self, name: &str, root: &std::path::Path) -> laravel::Result<Self> {
        let admission = self.native.as_ref().ok_or(ScopeError::Missing)?;
        let (store, disk) = crate::run_central(admission.issuer().grant_central()?, async {
            let handle = admission.runtime().registry().clone();
            let store = crate::resources::Store::bound_memory(handle.clone(), name)?;
            let disk = crate::resources::Disk::bound_new(handle, root, name, "files")?;
            Ok::<_, laravel::Error>((store, Arc::new(disk)))
        })
        .await??;
        Ok(self
            .extension(Facility::Cache, name, move |app, _| {
                app.instance(store.clone());
                Ok(())
            })
            .extension(Facility::Filesystem, name, move |app, _| {
                app.instance(disk.clone());
                Ok(())
            }))
    }

    #[cfg(feature = "sqlite")]
    pub async fn queue(
        self,
        connection: &str,
        queue: &str,
        keys: crate::queue::QueueKeys,
        transport: &std::path::Path,
        pipeline: impl FnOnce(&AuthorityVerifier) -> laravel::Result<Pipeline>,
        configure: impl FnOnce(&mut crate::queue::IdQueue) -> laravel::Result<()>,
    ) -> laravel::Result<Self> {
        let admission = self.native.as_ref().ok_or(ScopeError::Missing)?;
        let (service, driver) = crate::run_central(admission.issuer().grant_central()?, async {
            if admission.registry().is_registry_file(transport)? {
                return Err(ScopeError::Conflict.into());
            }
            let mut service = crate::queue::IdQueue::new(
                admission.runtime(),
                keys,
                connection.into(),
                queue.into(),
            )?;
            service.bootstrap(pipeline(&admission.issuer().verifier())?)?;
            configure(&mut service)?;
            let service = Arc::new(service);
            let driver = service.sqlite_driver(transport).await?;
            Ok::<_, laravel::Error>((service, driver))
        })
        .await??;
        let name = connection.to_owned();
        Ok(self.extension(Facility::Queue, connection, move |app, _| {
            app.instance(service.clone());
            let driver = driver.clone();
            app.queue().extend(&name, move |_, _| {
                let driver = driver.clone();
                async move { Ok(driver) }
            });
            Ok(())
        }))
    }

    // Reserved for internal V5 composition until public activation.
    pub fn ingress<P: Policy>(
        self,
        policy: impl Fn() -> P + Send + Sync + 'static,
        pipeline: impl Fn(&AuthorityVerifier) -> laravel::Result<Pipeline> + Send + Sync + 'static,
    ) -> Self {
        let native = self.native.clone();
        self.gateway(move |settings| {
            let admission = native.as_ref().ok_or(ScopeError::Missing)?;
            let issuer = admission.issuer();
            let directory = NativeDirectory {
                registry: admission.registry().clone(),
                profile: settings.identity.clone(),
            };
            Ok((
                issuer.clone(),
                directory,
                policy(),
                pipeline(&issuer.verifier())?,
            ))
        })
    }

    fn selected(&self, config: &TenancyConfig) -> laravel::Result<Vec<&Extension>> {
        config.validate()?;
        if self.ingress.len() != usize::from(config.identification.is_some()) {
            return Err(invalid(
                "configure tenancy.identification and register exactly one .ingress(...) provider together",
            ));
        }
        let mut known = HashSet::new();
        for extension in &self.extensions {
            if !label(&extension.selection.implementation) || !known.insert(&extension.selection) {
                return Err(invalid(
                    "invalid or duplicate tenancy implementation registration",
                ));
            }
        }
        config.extensions.iter().map(|wanted| {
            self.extensions.iter().find(|entry| entry.selection == *wanted)
                .ok_or_else(|| invalid("selected tenancy implementation is not registered in the application's provider"))
        }).collect()
    }
}

impl ServiceProvider for ConfiguredTenancyProvider {
    fn providers(&self, providers: &mut Providers) {
        // Register console commands only once; legacy explicit schema/fleet
        // bindings and the configured central installation path remain valid.
        providers.add(TenancyConsoleProvider::default());
    }

    fn register(&self, app: &mut Registrar) {
        if std::mem::replace(&mut app.builder::<ConfiguredProviderRegistered>().0, true) {
            app.instance(RegistrationResult(Some(
                "register ConfiguredTenancyProvider only once".into(),
            )));
            return;
        }
        // Laravel may skip the nested console when a host registers its own.
        if let Some(installer) = &self.installer {
            app.builder::<super::SchemaAdapters>()
                .0
                .push(installer.clone());
        }
        let config = app.config().get::<TenancyConfig>().cloned();
        let result = match config {
            None => Err(invalid(
                "missing TenancyConfig: load src/config/tenancy.rs with Application::with_config before boot",
            )),
            Some(config) => {
                if app.config().get::<Tenancy>().is_some()
                    || app.config().get::<TenancyProfile>().is_some()
                {
                    Err(invalid(
                        "remove legacy report/profile sections when using TenancyConfig",
                    ))
                } else {
                    self.selected(&config).and_then(|selected| {
                        let installation = super::CentralTenancy::settings(app.config())?;
                        if let Some(native) = &self.native {
                            if self.installer.is_some() { return Err(ScopeError::Conflict.into()); }
                            if config.database.central_connection.is_some() || config.database.central_adapter.is_some()
                                || installation.is_some_and(super::CentralTenancy::is_configured) {
                                let base = &app.config().app.base_path;
                                let central = config.installation.resolve_connection(app.config().get().ok_or(ScopeError::Missing)?, &config.database, base)?;
                                if !native.registry().matches_binding(&base.join(&config.protection_directory), &central)? {
                                    return Err(ScopeError::Conflict.into());
                                }
                            }
                        }
                        config.validate_host_database(
                            app.config().get::<Database>(),
                            installation,
                            &app.config().app.base_path,
                        )?;
                        if let Some(native) = &self.native {
                            app.builder::<super::run::NativeBinding>().0 = Some(native.clone());
                        }
                        if let Some(register) = self.ingress.first() {
                            register(app, &config).map_err(|_| invalid("tenancy middleware registration failed: check the directory, access policy and request pipeline"))?;
                        }
                        for extension in selected {
                            // Do not expose arbitrary factory errors, which
                            // may contain credentials or private endpoints.
                            (extension.register)(app, &config).map_err(|_| invalid("tenancy extension registration failed; check the selected provider implementation and protected settings"))?;
                        }
                        Ok(())
                    })
                }
            }
        };
        // Registrar's native register hook is infallible. Refuse boot before
        // handling requests or commands if registration could not complete.
        app.instance(RegistrationResult(
            result.err().map(|error| error.to_string()),
        ));
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        if let Some(message) = &app.resolve::<RegistrationResult>().await?.0 {
            return Err(std::io::Error::other(message.clone()).into());
        }
        if self.native.is_some() {
            // A separately registered console provider can also supply an installer.
            if !app.resolve::<super::SchemaAdapters>().await?.0.is_empty() {
                return Err(ScopeError::Conflict.into());
            }
            app.resolve::<super::run::Runtime>().await?;
        }
        Ok(())
    }
}

fn invalid(message: &'static str) -> laravel::Error {
    std::io::Error::other(message).into()
}

fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

struct NativeDirectory {
    registry: Arc<NativeRegistry>,
    profile: TenancyProfile,
}
impl Directory for NativeDirectory {
    type Permit = ();
    async fn find(
        &self,
        hint: &identification::Hint,
        relations: &[&str],
    ) -> Result<Vec<identification::Observation>, identification::Failure> {
        use identification::{Failure, Hint, Observation};
        if !relations.is_empty() {
            return Err(Failure::Rejected);
        }
        let row = match hint {
            Hint::Domain(host) => self.registry.resolve_domain(host).await,
            Hint::Column("id", value) => {
                self.registry
                    .get(
                        &self
                            .profile
                            .parse_id(value)
                            .map_err(|_| Failure::Rejected)?,
                    )
                    .await
            }
            _ => return Err(Failure::Rejected),
        }
        .map_err(|_| Failure::Unavailable)?;
        let Some(row) = row.filter(|r| r.is_active()) else {
            return Ok(vec![]);
        };
        let id = self
            .profile
            .checked_id(row.tenant_id().clone())
            .map_err(|_| Failure::Rejected)?;
        Ok(vec![Observation {
            id,
            revision: row
                .revision()
                .number()
                .try_into()
                .map_err(|_| Failure::Unavailable)?,
            related: Default::default(),
        }])
    }
    // The gateway consumes the exact observed revision in V5 acquire_execution.
    async fn admit(
        &self,
        _: &[identification::Hint],
        _: &identification::Observation,
    ) -> Result<(), identification::Failure> {
        Ok(())
    }
}
