//! Configured, read-only console work on existing tenant SQLite databases.
use crate::{
    Authority, ScopeError, TenantId, current_tenant,
    database::{TenantConnection, TenantDatabases},
    run_tenant,
};
use laravel::{
    Result,
    config::Section,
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

/// Laravel config section. Each text ID owns one distinct absolute SQLite path.
#[derive(Clone)]
pub struct Tenancy {
    pub tenants: Vec<(String, PathBuf)>,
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

struct Runtime {
    authority: Authority,
    databases: TenantDatabases,
}

impl Runtime {
    fn build(config: &Tenancy) -> Result<Self> {
        let authority = Authority::new();
        let mut files = Vec::new();
        for (name, path) in &config.tenants {
            let id = name.parse::<TenantId>()?;
            if !path.is_absolute() {
                return Err(ScopeError::Conflict.into());
            }
            authority.activate(&id)?;
            files.push((id, name.clone(), path.clone()));
        }
        let verifier = authority.verifier();
        let mut seen = HashSet::new();
        for rule in &config.permissions {
            verifier.snapshot_tenant(&rule.tenant.parse()?)?;
            if !rule.supported || !seen.insert((rule.uid, &rule.tenant, &rule.argv)) {
                return Err(ScopeError::Conflict.into());
            }
        }
        Ok(Self {
            databases: TenantDatabases::sqlite(&verifier, files)?,
            authority,
        })
    }
}

pub(super) fn bind(app: &mut Registrar) {
    app.singleton(|app| async move {
        let config = app.config().get::<Tenancy>().ok_or(ScopeError::Missing)?;
        Runtime::build(config).map_err(|_| {
            std::io::Error::other("invalid tenancy configuration or unavailable database").into()
        })
    });
    // Resolve afresh for each injection. A singleton connection could retain
    // the first command's owner across subsequent calls in the same host.
    app.bind(|app| async move {
        current_tenant()?;
        let runtime = app.resolve::<Runtime>().await?;
        Ok(ConfiguredTenantConnection(runtime.databases.current()?))
    });
}

/// Run an allowed application command on one configured tenant.
#[derive(clap::Parser)]
#[command(name = "tenancy:run")]
pub(super) struct Run {
    /// One configured text tenant ID.
    #[arg(long)]
    tenant: String,
    /// Exact command name and its arguments, following --.
    #[arg(last = true, required = true, num_args = 1.., value_name = "COMMAND_AND_ARGS")]
    argv: Vec<String>,
}

#[laravel::console::command]
impl Run {
    async fn handle(self, config: Section<Tenancy>, console: &mut Console) -> Result<u8> {
        if current_tenant() != Err(ScopeError::Missing) {
            return Err(ScopeError::Conflict.into());
        }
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
        let owner = runtime
            .authority
            .verifier()
            .snapshot_tenant(&self.tenant.parse()?)?;
        let grant = runtime.authority.grant_tenant(owner)?;
        run_tenant(grant, async {
            runtime
                .databases
                .current()?
                .verify_sqlite()
                .await
                .map_err(|_| std::io::Error::other("tenant database unavailable"))?;
            (rule.dispatch)(&self.argv, console).await
        })
        .await?
    }
}
