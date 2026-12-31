//! Configured, read-only console work on existing tenant databases.
use super::{TenancyConfig, TenancyProfile};
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use crate::database::TenantDatabases;
use crate::{
    ScopeError, TenantId, current_tenant,
    database::TenantConnection,
    durable::{NativeAdmission, run_durable_tenant},
};
use laravel::{
    Result,
    config::database::ConnectionConfig,
    console::{Command, Console, clap},
    container::Registrar,
};
use std::{collections::HashSet, ops::Deref, path::PathBuf, pin::Pin};

/// Guarded read-only connection for the tenant admitted by `tenancy:run`.
pub struct ConfiguredTenantConnection(TenantConnection);

impl Deref for ConfiguredTenantConnection {
    type Target = TenantConnection;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Dedicated read-only report targets and their exact command permissions.
#[derive(Clone, Default)]
pub struct Tenancy {
    /// Canonical IDs and absolute SQLite paths.
    pub tenants: Vec<(String, PathBuf)>,
    /// Typed Laravel PostgreSQL, MySQL or MariaDB connections.
    pub servers: Vec<(String, ConnectionConfig)>,
    pub permissions: Vec<RunPermission>,
}

type Dispatch = for<'a> fn(
    &'a [String],
    &'a mut Console,
) -> Pin<Box<dyn Future<Output = Result<u8>> + Send + 'a>>;

/// One exact operator, tenant and argument vector, bound to a command type.
/// No shell, command-name lookup, or wildcard expansion is involved.
#[derive(Clone)]
pub struct RunPermission {
    uid: u32,
    tenant: String,
    argv: Vec<String>,
    dispatch: Dispatch,
    supported: bool,
}

impl RunPermission {
    /// Allow a short-lived Laravel command. Omit the command name from args.
    pub fn new<C: Command>(uid: u32, tenant: &str, args: &[&str]) -> Self {
        let name = C::command().get_name().to_owned();
        let supported = !C::LONG_RUNNING
            && !C::TICKS
            && C::ISOLATION.is_none()
            && !name.starts_with("tenancy:")
            && !name.starts_with('-')
            && !name.is_empty();
        Self {
            uid,
            tenant: tenant.into(),
            argv: std::iter::once(name)
                .chain(args.iter().map(|s| s.to_string()))
                .collect(),
            supported,
            dispatch: |argv, console| {
                Box::pin(async move {
                    let command = C::try_parse_from(argv).map_err(|_| ScopeError::Conflict)?;
                    command.handle(console).await
                })
            },
        }
    }
}

#[derive(Default)]
pub(super) struct NativeBinding(pub Option<NativeAdmission>);
pub(super) struct OpenRegistry(pub NativeAdmission);

pub(super) struct Runtime {
    native: NativeAdmission,
    profile: TenancyProfile,
    #[cfg(feature = "sqlite")]
    databases: TenantDatabases,
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    servers: TenantDatabases,
    server_ids: HashSet<TenantId>,
}

impl Runtime {
    async fn build(
        native: NativeAdmission,
        config: &Tenancy,
        profile: &TenancyProfile,
    ) -> Result<Self> {
        let mut ids = HashSet::new();
        let mut bind = |name: &str| -> Result<TenantId> {
            let id = profile.parse_id(name)?;
            if !ids.insert(id.clone()) {
                return Err(ScopeError::Conflict.into());
            }
            Ok(id)
        };
        #[cfg(feature = "sqlite")]
        let files = {
            let mut files = Vec::new();
            for (name, path) in &config.tenants {
                if !path.is_absolute() {
                    return Err(ScopeError::Conflict.into());
                }
                files.push((bind(name)?, name.clone(), path.clone()));
            }
            files
        };
        #[cfg(not(feature = "sqlite"))]
        if !config.tenants.is_empty() {
            return Err(ScopeError::Conflict.into());
        }
        let mut server_ids = HashSet::new();
        #[cfg(any(feature = "postgres", feature = "mysql"))]
        let mut servers = Vec::new();
        for (name, _connection) in &config.servers {
            let id = bind(name)?;
            #[cfg(any(feature = "postgres", feature = "mysql"))]
            servers.push((id.clone(), name.clone(), _connection.clone()));
            server_ids.insert(id);
        }
        #[cfg(not(any(feature = "postgres", feature = "mysql")))]
        if !server_ids.is_empty() {
            return Err(std::io::Error::other(
                "server database driver unavailable: enable postgres or mysql",
            )
            .into());
        }
        let verifier = native.issuer().verifier();
        let mut seen = HashSet::new();
        for rule in &config.permissions {
            let id = profile.parse_id(&rule.tenant)?;
            if !ids.contains(&id) {
                return Err(ScopeError::Conflict.into());
            }
            verifier.snapshot_tenant(&id)?;
            if !rule.supported || !seen.insert((rule.uid, &rule.tenant, &rule.argv)) {
                return Err(ScopeError::Conflict.into());
            }
        }
        Ok(Self {
            #[cfg(feature = "sqlite")]
            databases: TenantDatabases::sqlite_native(&native, files).await?,
            #[cfg(any(feature = "postgres", feature = "mysql"))]
            servers: TenantDatabases::configured_servers(&verifier, &native, servers).await?,
            native,
            server_ids,
            profile: profile.clone(),
        })
    }

    fn current(&self) -> Result<TenantConnection> {
        if self.server_ids.contains(&current_tenant()?) {
            #[cfg(any(feature = "postgres", feature = "mysql"))]
            return self.servers.current();
            #[cfg(not(any(feature = "postgres", feature = "mysql")))]
            return Err(ScopeError::Unavailable.into());
        }
        #[cfg(feature = "sqlite")]
        {
            self.databases.current()
        }
        #[cfg(not(feature = "sqlite"))]
        {
            Err(ScopeError::Unavailable.into())
        }
    }
}

fn reports(host: &laravel::config::Config) -> Result<&TenancyConfig> {
    if host.get::<Tenancy>().is_some() || host.get::<TenancyProfile>().is_some() {
        return Err(std::io::Error::other("configure tenant reports in TenancyConfig only").into());
    }
    host.get::<TenancyConfig>()
        .ok_or(ScopeError::Missing.into())
}

pub(super) fn bind(app: &mut Registrar) {
    #[cfg(unix)]
    super::installed::bind(app);
    app.builder::<NativeBinding>();
    app.singleton(|app| async move {
        if let Some(admission) = app.resolve::<NativeBinding>().await?.0.clone() {
            return Ok(OpenRegistry(admission));
        }
        let host = app.config();
        let config = host.get::<TenancyConfig>().ok_or(ScopeError::Missing)?;
        config
            .open_registry(host.get().ok_or(ScopeError::Missing)?, &host.app.base_path)
            .await
            .map(OpenRegistry)
    });
    app.singleton(|app| async move {
        let host = app.config();
        let central_section = super::CentralTenancy::settings(host)?;
        let database = host.get::<laravel::config::database::Database>();
        let config = reports(host)?;
        if let Some(central) = central_section.filter(|section| section.is_configured()) {
            let target = central.resolve_connection(database.unwrap_or(&Default::default()), &config.database, &host.app.base_path)?;
            super::configured::reject_report_overlap(&target, &config.reports)?;
        }
        config.validate_host_database(database, central_section, &host.app.base_path)?;
        let admission = app.resolve::<OpenRegistry>().await?;
        admission.0.central(Runtime::build(admission.0.clone(), &config.reports, &config.identity)).await.map_err(|_| std::io::Error::other("invalid tenancy report configuration, unavailable driver (enable postgres or mysql), or unavailable database").into())
    });
    // Resolve afresh for each injection. A singleton connection could retain
    // the first command's owner across subsequent calls in the same host.
    app.bind(|app| async move {
        current_tenant()?;
        let runtime = app.resolve::<Runtime>().await?;
        Ok(ConfiguredTenantConnection(runtime.current()?))
    });
}

/// Run an allowed application command on one configured tenant.
#[derive(clap::Parser)]
#[command(name = "tenancy:run")]
pub(super) struct Run {
    /// One configured canonical tenant ID.
    #[arg(long)]
    tenant: String,
    /// Exact command name and its arguments, following --.
    #[arg(last = true, required = true, num_args = 1.., value_name = "COMMAND_AND_ARGS")]
    argv: Vec<String>,
}

#[laravel::console::command]
impl Run {
    async fn handle(self, console: &mut Console) -> Result<u8> {
        if current_tenant() != Err(ScopeError::Missing) {
            return Err(ScopeError::Conflict.into());
        }
        let host = laravel::config();
        let config = &reports(&host)?.reports;
        let uid = rustix::process::getuid();
        let effective_uid = rustix::process::geteuid();
        let rule = config
            .permissions
            .iter()
            .find(|rule| {
                uid == effective_uid
                    && rule.uid == uid.as_raw()
                    && rule.tenant == self.tenant
                    && rule.argv == self.argv
            })
            .ok_or_else(|| std::io::Error::other("tenancy:run denied"))?;

        let runtime = laravel::resolve::<Runtime>().await?;
        let id = runtime.profile.parse_id(&self.tenant)?;
        let work = async {
            runtime
                .current()?
                .verify_configured()
                .await
                .map_err(|_| std::io::Error::other("tenant database unavailable"))?;
            (rule.dispatch)(&self.argv, console).await
        };
        let admission = &runtime.native;
        let grant = admission
            .central(async { Ok(admission.authorize(admission.observe(&id).await?)?) })
            .await?;
        run_durable_tenant(grant, work).await
    }
}
