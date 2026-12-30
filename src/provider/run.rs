//! Configured, read-only console work on existing tenant databases.
use super::{DatabaseAdapter, TenancyConfig, TenancyProfile};
use crate::{
    Authority, ScopeError, TenantId, current_tenant,
    database::{TenantConnection, TenantDatabases},
    durable::{NativeAdmission, run_durable_tenant},
    run_central, run_tenant,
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

/// Laravel config section. Each canonical ID owns one distinct absolute SQLite path.
#[derive(Clone)]
pub struct Tenancy {
    pub tenants: Vec<(String, PathBuf)>,
    pub permissions: Vec<RunPermission>,
}

/// Optional server database bindings. Keep permissions in `Tenancy` and
/// leave its SQLite list empty for server-only applications. Use typed
/// Laravel PostgreSQL, MySQL or MariaDB connection options, not URLs.
#[derive(Clone, Default)]
pub struct ServerTenancy {
    pub tenants: Vec<(String, ConnectionConfig)>,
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

pub(super) struct Runtime {
    native: Option<NativeAdmission>,
    authority: Authority,
    profile: Option<TenancyProfile>,
    databases: TenantDatabases,
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    servers: TenantDatabases,
    server_ids: HashSet<TenantId>,
}

impl Runtime {
    fn parse_id(profile: Option<&TenancyProfile>, value: &str) -> Result<TenantId> {
        Ok(match profile {
            Some(profile) => profile.parse_id(value)?,
            None => value.parse()?,
        })
    }

    async fn build(
        native: Option<NativeAdmission>,
        config: &Tenancy,
        servers: Option<&ServerTenancy>,
        profile: Option<&TenancyProfile>,
    ) -> Result<Self> {
        // Legacy hosts without this section keep their explicit per-tenant
        // bindings. New hosts must select an adapter before admitting work.
        if let Some(profile) = profile {
            let adapter = profile.database_adapter()?;
            if adapter != DatabaseAdapter::Sqlite && !config.tenants.is_empty() {
                return Err(ScopeError::Conflict.into());
            }
            for (_, connection) in servers.into_iter().flat_map(|s| &s.tenants) {
                if adapter == DatabaseAdapter::Sqlite {
                    return Err(ScopeError::Conflict.into());
                }
                adapter.validate_connection(connection)?;
            }
        }
        let authority = native
            .as_ref()
            .map_or_else(Authority::new, |a| a.issuer().clone());
        let mut files = Vec::new();
        let mut ids = HashSet::new();
        for (name, path) in &config.tenants {
            let id = Self::parse_id(profile, name)?;
            if !path.is_absolute() || !ids.insert(id.clone()) {
                return Err(ScopeError::Conflict.into());
            }
            if native.is_none() {
                authority.activate(&id)?;
            }
            files.push((id, name.clone(), path.clone()));
        }
        let mut server_ids = HashSet::new();
        for (name, _) in servers.into_iter().flat_map(|s| &s.tenants) {
            let id = Self::parse_id(profile, name)?;
            if !ids.insert(id.clone()) {
                return Err(ScopeError::Conflict.into());
            }
            if native.is_none() {
                authority.activate(&id)?;
            }
            server_ids.insert(id);
        }
        #[cfg(not(any(feature = "postgres", feature = "mysql")))]
        if !server_ids.is_empty() {
            return Err(std::io::Error::other(
                "server database driver unavailable: enable postgres or mysql",
            )
            .into());
        }
        let verifier = authority.verifier();
        let mut seen = HashSet::new();
        for rule in &config.permissions {
            verifier.snapshot_tenant(&Self::parse_id(profile, &rule.tenant)?)?;
            if !rule.supported || !seen.insert((rule.uid, &rule.tenant, &rule.argv)) {
                return Err(ScopeError::Conflict.into());
            }
        }
        Ok(Self {
            databases: match &native {
                Some(admission) => TenantDatabases::sqlite_native(admission, files).await?,
                None => TenantDatabases::sqlite(&verifier, files)?,
            },
            #[cfg(any(feature = "postgres", feature = "mysql"))]
            servers: TenantDatabases::configured_servers(
                &verifier,
                native.as_ref(),
                servers
                    .into_iter()
                    .flat_map(|s| &s.tenants)
                    .map(|(name, config)| {
                        Ok((Self::parse_id(profile, name)?, name.clone(), config.clone()))
                    })
                    .collect::<Result<Vec<_>>>()?,
            )
            .await?,
            native,
            server_ids,
            authority,
            profile: profile.cloned(),
        })
    }

    fn current(&self) -> Result<TenantConnection> {
        if self.server_ids.contains(&current_tenant()?) {
            #[cfg(any(feature = "postgres", feature = "mysql"))]
            return self.servers.current();
            #[cfg(not(any(feature = "postgres", feature = "mysql")))]
            return Err(ScopeError::Unavailable.into());
        }
        self.databases.current()
    }
}

pub(super) fn bind(app: &mut Registrar) {
    app.builder::<NativeBinding>();
    app.singleton(|app| async move {
        let host = app.config();
        let central_section = host.get::<super::CentralTenancy>();
        let database = host.get::<laravel::config::database::Database>();
        let default_database = laravel::config::database::Database::default();
        let settings = super::DatabaseSettings::default();
        let central = central_section.filter(|central| central.is_configured())
            .map(|central| central.resolve_connection(
                database.unwrap_or(&default_database),
                host.get::<TenancyConfig>().map(|config| &config.database).unwrap_or(&settings),
                &host.app.base_path,
            )).transpose()?;
        if let Some(config) = app.config().get::<TenancyConfig>() {
            if app.config().get::<Tenancy>().is_some()
                || app.config().get::<ServerTenancy>().is_some()
                || app.config().get::<TenancyProfile>().is_some()
            {
                return Err(ScopeError::Conflict.into());
            }
            config.validate_host_database(database, central_section, &host.app.base_path)?;
            if let Some(central) = central.as_ref() {
                super::configured::reject_report_overlap(central, &config.reports, Some(&config.servers))?;
            }
            let native = app.resolve::<NativeBinding>().await?.0.clone();
            let build = Runtime::build(
                native.clone(),
                &config.reports,
                Some(&config.servers),
                Some(&config.identity),
            );
            // Laravel initializes singletons on a separate task. Enter central scope there.
            return match native {
                Some(admission) => run_central(admission.issuer().grant_central()?, build).await?,
                None => build.await,
            }.map_err(|_| std::io::Error::other("invalid tenancy report configuration or unavailable database").into());
        }
        let config = app.config().get::<Tenancy>().ok_or(ScopeError::Missing)?;
        let servers = app.config().get::<ServerTenancy>();
        if let Some(central) = central.as_ref() {
            super::configured::reject_report_overlap(central, config, servers)?;
        }
        let profile = app.config().get::<TenancyProfile>();
        Runtime::build(None, config, servers, profile).await.map_err(|_| {
            std::io::Error::other("invalid tenancy configuration, unavailable driver (enable postgres or mysql), or unavailable database").into()
        })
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
        let config = match host.get::<TenancyConfig>() {
            Some(config) => &config.reports,
            None => host.get::<Tenancy>().ok_or(ScopeError::Missing)?,
        };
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
        let id = Runtime::parse_id(runtime.profile.as_ref(), &self.tenant)?;
        let work = async {
            runtime
                .current()?
                .verify_configured()
                .await
                .map_err(|_| std::io::Error::other("tenant database unavailable"))?;
            (rule.dispatch)(&self.argv, console).await
        };
        if let Some(admission) = &runtime.native {
            let grant = run_central(runtime.authority.grant_central()?, async {
                Ok::<_, laravel::Error>(admission.authorize(admission.observe(&id).await?)?)
            })
            .await??;
            return run_durable_tenant(grant, work).await;
        }
        let owner = runtime.authority.verifier().snapshot_tenant(&id)?;
        run_tenant(runtime.authority.grant_tenant(owner)?, work).await?
    }
}
