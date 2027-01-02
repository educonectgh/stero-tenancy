//! Lazy, deny-by-default migration bindings for installed dedicated databases.
use super::{
    ConfiguredTenancyProvider, DatabaseAdapter, DatabaseStrategy, Facility, TenancyConfig,
    central::InstallError, run::OpenRegistry,
};
use crate::{
    ScopeError, TenancyManager, TenantId,
    database::maintenance::TenantMigrations,
    durable::console::{CommandOutput, FleetConsole, Operator},
};
use laravel::{Result, str::Uuid};
use std::{pin::Pin, sync::Arc};

/// One approved allocation and a stable operation ID. No UID is authorized by default.
#[derive(Clone)]
pub struct MigrationTarget {
    tenant: TenantId,
    operation: Uuid,
    pub preview_uids: Vec<u32>,
    pub apply_uids: Vec<u32>,
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    allocation: Option<Arc<crate::database::ServerAllocation>>,
}

impl MigrationTarget {
    fn new(tenant: TenantId, operation: Uuid) -> Self {
        Self {
            tenant,
            operation,
            preview_uids: vec![],
            apply_uids: vec![],
            #[cfg(any(feature = "postgres", feature = "mysql"))]
            allocation: None,
        }
    }

    #[cfg(feature = "sqlite")]
    pub fn sqlite(tenant: TenantId, operation: Uuid) -> Self {
        Self::new(tenant, operation)
    }

    #[cfg(any(feature = "postgres", feature = "mysql"))]
    pub fn server(allocation: crate::database::ServerAllocation, operation: Uuid) -> Self {
        let mut target = Self::new(allocation.tenant.clone(), operation);
        target.allocation = Some(Arc::new(allocation));
        target
    }
}

/// Operator policy and allocation inventory. Enrollment never populates these fields.
#[derive(Clone, Default)]
pub struct MigrationSettings {
    pub targets: Vec<MigrationTarget>,
    pub list_uids: Vec<u32>,
    #[cfg(feature = "sqlite")]
    pub sqlite_directory: std::path::PathBuf,
    #[cfg(feature = "sqlite")]
    pub sqlite_version: String,
    /// Independent Laravel server connection for tenant maintenance.
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    pub control_connection: Option<String>,
}

impl Operator for MigrationSettings {
    fn permit(&self, command: &str, args: &[String], tenant: Option<&TenantId>) -> bool {
        let uid = rustix::process::getuid();
        if uid != rustix::process::geteuid() {
            return false;
        }
        let uid = uid.as_raw();
        let target = self.targets.iter().find(|t| Some(&t.tenant) == tenant);
        match command {
            "list" => {
                args == ["active"]
                    && self.list_uids.contains(&uid)
                    && (tenant.is_none() || target.is_some())
            }
            "migrate" => target.is_some_and(|t| {
                args == ["--preview"] && t.preview_uids.contains(&uid)
                    || args.is_empty() && t.apply_uids.contains(&uid)
            }),
            _ => false,
        }
    }

    fn invoke(
        &self,
        _: String,
        _: Vec<String>,
    ) -> Pin<Box<dyn Future<Output = Result<CommandOutput>> + Send>> {
        Box::pin(async { Err(ScopeError::Conflict.into()) })
    }
}

impl ConfiguredTenancyProvider {
    /// Register the separately compiled tenant set. Resolve the protected registry
    /// only when a command actually requests the fleet.
    pub fn installed_migrations(self, name: &str, files: TenantMigrations) -> Self {
        let files = Arc::new(files);
        self.extension(Facility::Fleet, name, move |app, _| {
            let files = files.clone();
            app.singleton(move |app| {
                let files = files.clone();
                async move {
                    let manager = app
                        .resolve::<OpenRegistry>()
                        .await
                        .map_err(|error| {
                            if error.is::<InstallError>() {
                                error
                            } else {
                                InstallError::Recovery.into()
                            }
                        })?
                        .0
                        .clone();
                    let config = app.config();
                    let settings = config.section::<TenancyConfig>();
                    manager
                        .central(async {
                            settings.migration_console(&manager, config, files).await
                        })
                        .await
                }
            });
            Ok(())
        })
    }
}

impl TenancyConfig {
    async fn migration_console(
        &self,
        manager: &TenancyManager,
        _host: &laravel::config::Config,
        files: Arc<TenantMigrations>,
    ) -> Result<FleetConsole> {
        if self.database.strategy != DatabaseStrategy::Dedicated
            || self.migrations.targets.is_empty()
        {
            return Err(InstallError::Allocation.into());
        }
        let policy = Arc::new(self.migrations.clone());
        let mut targets = Vec::new();
        for t in &policy.targets {
            let row = manager
                .registry()
                .get(&t.tenant)
                .await?
                .filter(|row| row.is_active())
                .ok_or(InstallError::Allocation)?;
            targets.push((row.revision().clone(), t.operation));
        }
        let adapter = self.identity.database_adapter()?;
        #[cfg(feature = "sqlite")]
        if adapter == DatabaseAdapter::Sqlite {
            use crate::persistent_registry::fleet::SqliteFiles;
            let root = policy.sqlite_directory.clone();
            let version = policy.sqlite_version.clone();
            #[cfg(any(feature = "postgres", feature = "mysql"))]
            if policy.targets.iter().any(|t| t.allocation.is_some()) {
                return Err(InstallError::Allocation.into());
            }
            if !root.is_absolute() || version.is_empty() {
                return Err(InstallError::Allocation.into());
            }
            return FleetConsole::native_migrations(
                manager.clone(),
                policy,
                targets,
                files,
                move |manager, _| {
                    SqliteFiles::native(manager, &root, &version, ExistingFiles)
                        .map_err(|_| InstallError::Allocation.into())
                },
            );
        }
        #[cfg(any(feature = "postgres", feature = "mysql"))]
        {
            let backend = self
                .server_backend(_host, adapter)
                .map_err(|_| InstallError::Allocation)?;
            FleetConsole::native_migrations(manager.clone(), policy, targets, files, backend)
        }
        #[cfg(not(any(feature = "postgres", feature = "mysql")))]
        Err(InstallError::Allocation.into())
    }

    #[cfg(any(feature = "postgres", feature = "mysql"))]
    fn server_backend(
        &self,
        host: &laravel::config::Config,
        adapter: DatabaseAdapter,
    ) -> Result<
        impl Fn(&TenancyManager, &TenantId) -> Result<crate::database::NativeServer>
        + Send
        + Sync
        + 'static,
    > {
        use crate::database::{NativeServer, ServerAllocation};
        use laravel::config::database::Source;
        use std::collections::{HashMap, HashSet};
        let db = &host.database;
        let control = self
            .migrations
            .control_connection
            .as_ref()
            .and_then(|name| db.connections.get(name))
            .ok_or(InstallError::Allocation)?;
        let control = super::central_source::normalize(control, None)?;
        adapter.validate_connection(&control)?;
        let central =
            self.installation
                .resolve_connection(db, &self.database, &host.app.base_path)?;
        let writer = self
            .writer_connection
            .as_ref()
            .and_then(|name| db.connections.get(name))
            .map(|c| super::central_source::normalize(c, None))
            .transpose()?;
        let prefix = self.database.prefix.clone();
        let suffix = self.database.suffix.clone();
        let mut allocations = HashMap::new();
        let mut databases = HashSet::new();
        let mut roles = HashSet::new();
        let mut ids = HashSet::new();
        fn identity(source: &Source) -> Option<(&str, &str)> {
            match source {
                #[cfg(feature = "postgres")]
                Source::Postgres(o) => Some((&o.username, o.database.as_deref()?)),
                #[cfg(feature = "mysql")]
                Source::MySql(o) | Source::MariaDb(o) => {
                    Some((&o.username, o.database.as_deref()?))
                }
                _ => None,
            }
        }
        let (login, control_db) = identity(&control.source).ok_or(InstallError::Allocation)?;
        for t in &self.migrations.targets {
            let a = t.allocation.clone().ok_or(InstallError::Allocation)?;
            let name = format!("{prefix}{}{suffix}", a.database_component);
            if std::iter::once(&central).chain(writer.iter()).any(|c| {
                identity(&c.source).is_some_and(|(user, database)| {
                    login == user
                        || a.runtime_role == user
                        || database.eq_ignore_ascii_case(&name)
                        || database.eq_ignore_ascii_case(control_db)
                })
            }) || !databases.insert(name.to_ascii_lowercase())
                || !roles.insert(a.runtime_role.clone())
                || !ids.insert(a.allocation_id)
                || allocations.insert(t.tenant.clone(), a).is_some()
            {
                return Err(InstallError::Allocation.into());
            }
        }
        Ok(move |manager: &TenancyManager, tenant: &TenantId| {
            let a = allocations.get(tenant).ok_or(InstallError::Allocation)?;
            let allocation = ServerAllocation {
                tenant: tenant.clone(),
                database_component: a.database_component.clone(),
                runtime_role: a.runtime_role.clone(),
                allocation_id: a.allocation_id,
            };
            match &control.source {
                #[cfg(feature = "postgres")]
                Source::Postgres(o) => crate::database::NativePostgresProvisioner::native(
                    manager,
                    o.clone(),
                    &prefix,
                    &suffix,
                    allocation,
                )
                .map(NativeServer::Postgres),
                #[cfg(feature = "mysql")]
                Source::MySql(o) | Source::MariaDb(o) => {
                    use crate::database::{MySqlFlavor, NativeMySqlProvisioner};
                    let flavor = if adapter == DatabaseAdapter::MySql {
                        MySqlFlavor::MySql
                    } else {
                        MySqlFlavor::MariaDb
                    };
                    NativeMySqlProvisioner::native(
                        manager,
                        flavor,
                        o.clone(),
                        &prefix,
                        &suffix,
                        allocation,
                    )
                    .map(NativeServer::MySql)
                }
                _ => Err(InstallError::Allocation.into()),
            }
            .map_err(|_: laravel::Error| InstallError::Allocation.into())
        })
    }
}

#[cfg(feature = "sqlite")]
struct ExistingFiles;

#[cfg(feature = "sqlite")]
impl crate::persistent_registry::fleet::SqliteTemplate for ExistingFiles {
    async fn seed(
        &self,
        _: &mut laravel::db::Transaction<'_>,
        _: &crate::persistent_registry::TenantMetadata,
    ) -> Result<()> {
        Err(ScopeError::Conflict.into())
    }
    async fn personalize(
        &self,
        _: &mut laravel::db::Transaction<'_>,
        _: &crate::persistent_registry::TenantMetadata,
    ) -> Result<()> {
        Err(ScopeError::Conflict.into())
    }
}
