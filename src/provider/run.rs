//! Configured, read-only console work on existing tenant databases.
use super::{TenancyConfig, TenancyProfile};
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
        profile: Option<&TenancyProfile>,
    ) -> Result<Self> {
        let authority = native
            .as_ref()
            .map_or_else(Authority::new, |a| a.issuer().clone());
        let mut ids = HashSet::new();
        let mut bind = |name: &str| -> Result<TenantId> {
            let id = Self::parse_id(profile, name)?;
            if !ids.insert(id.clone()) {
                return Err(ScopeError::Conflict.into());
            }
            if native.is_none() {
                authority.activate(&id)?;
            }
            Ok(id)
        };
        let mut files = Vec::new();
        for (name, path) in &config.tenants {
            if !path.is_absolute() {
                return Err(ScopeError::Conflict.into());
            }
            files.push((bind(name)?, name.clone(), path.clone()));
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
            servers: TenantDatabases::configured_servers(&verifier, native.as_ref(), servers)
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

fn reports(host: &laravel::config::Config) -> Result<(&Tenancy, Option<&TenancyProfile>)> {
    let standalone = host.get::<Tenancy>();
    let profile = host.get::<TenancyProfile>();
    match host.get::<TenancyConfig>() {
        Some(_) if standalone.is_some() || profile.is_some() => Err(ScopeError::Conflict.into()),
        Some(config) => Ok((&config.reports, Some(&config.identity))),
        None => {
            let reports = standalone.ok_or(ScopeError::Missing)?;
            if let Some(profile) = profile {
                reports.validate_adapter(profile.database_adapter()?)?;
            }
            Ok((reports, profile))
        }
    }
}

pub(super) fn bind(app: &mut Registrar) {
    app.builder::<NativeBinding>();
    app.singleton(|app| async move {
        let host = app.config();
        let central_section = super::CentralTenancy::settings(host)?;
        let database = host.get::<laravel::config::database::Database>();
        let default_database = laravel::config::database::Database::default();
        let settings = super::DatabaseSettings::default();
        let central = central_section.filter(|central| central.is_configured())
            .map(|central| central.resolve_connection(
                database.unwrap_or(&default_database),
                host.get::<TenancyConfig>().map(|config| &config.database).unwrap_or(&settings),
                &host.app.base_path,
            )).transpose()?;
        let (reports, profile) = reports(host)?;
        if let Some(config) = host.get::<TenancyConfig>() {
            config.validate_host_database(database, central_section, &host.app.base_path)?;
        }
        if let Some(central) = central.as_ref() {
            super::configured::reject_report_overlap(central, reports)?;
        }
        let native = app.resolve::<NativeBinding>().await?.0.clone();
        let build = Runtime::build(native.clone(), reports, profile);
        // Laravel initializes singletons on a separate task. Enter central scope there.
        match native {
            Some(admission) => run_central(admission.issuer().grant_central()?, build).await?,
            None => build.await,
        }.map_err(|_| std::io::Error::other("invalid tenancy report configuration, unavailable driver (enable postgres or mysql), or unavailable database").into())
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
        let (config, _) = reports(&host)?;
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
