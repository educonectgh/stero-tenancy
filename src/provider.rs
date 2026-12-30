//! Laravel provider and authorized, storage-neutral central schema installation.
#[cfg(feature = "sqlite")]
mod run;
#[cfg(feature = "sqlite")]
pub use run::{ConfiguredTenantConnection, RunPermission, ServerTenancy, Tenancy};
#[cfg(feature = "sqlite")]
mod profile;
#[cfg(feature = "sqlite")]
pub use profile::{ConfiguredModelRegistry, DatabaseAdapter, IdGeneration, TenancyProfile};
#[cfg(feature = "sqlite")]
mod configured;
#[cfg(feature = "sqlite")]
pub use configured::{
    CentralRegistryMode, ConfiguredTenancyProvider, DatabaseSettings, DatabaseStrategy, Facility,
    Selection, TenancyConfig,
};
#[cfg(feature = "sqlite")]
pub(crate) mod central;
#[cfg(feature = "sqlite")]
mod central_source;
#[cfg(feature = "sqlite")]
pub use central::CentralTenancy;

use crate::{
    AuthorityVerifier, CentralGrant, ScopeError, current_tenant,
    identification::{Directory, Gateway, Ingress, Policy},
    run_central,
};
use laravel::{
    console::clap,
    container::{Container, Registrar, resolve},
    foundation::ServiceProvider,
};
use std::{future::Future, pin::Pin, sync::Arc};

/// Physical adapters must inspect the actual shape and reject foreign or
/// partial schemas. This table is independent of the Phase 1 registry.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Layout {
    Absent,
    /// tenancy_fields with a canonical binary tenant_id primary key and
    /// nullable attributes envelope (opaque text).
    AttributesV1,
    /// V1 plus nullable credential_ref envelope (opaque text).
    CurrentV2,
}
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Migration {
    CreateAttributes,
    AddCredentialReference,
}
impl Migration {
    pub fn before(self) -> Layout {
        match self {
            Self::CreateAttributes => Layout::Absent,
            Self::AddCredentialReference => Layout::AttributesV1,
        }
    }
    pub fn after(self) -> Layout {
        match self {
            Self::CreateAttributes => Layout::AttributesV1,
            Self::AddCredentialReference => Layout::CurrentV2,
        }
    }
}

/// Implement against a dedicated central store. Expose no tenant database
/// selector. Only authenticated operators may obtain installation grants.
pub trait CentralSchema: Send + Sync + 'static {
    fn authorize(&self) -> impl Future<Output = laravel::Result<CentralGrant>> + Send;
    fn inspect(&self) -> impl Future<Output = laravel::Result<Layout>> + Send;
    /// Compare the live shape with before() under exclusive migration
    /// control. Apply one atomic step, retaining all existing envelopes.
    /// Fail on contention or unexpected shape. Never drop or rebuild tables.
    fn apply(&self, step: Migration) -> impl Future<Output = laravel::Result<()>> + Send;
}

async fn migrate(store: &impl CentralSchema, verifier: &AuthorityVerifier) -> laravel::Result<()> {
    if current_tenant() != Err(ScopeError::Missing) {
        return Err(ScopeError::Conflict.into());
    }
    let grant = store.authorize().await?;
    run_central(grant, async {
        verifier.require_central()?;
        let mut layout = store.inspect().await?;
        for step in [
            Migration::CreateAttributes,
            Migration::AddCredentialReference,
        ] {
            if layout == step.before() {
                verifier.require_central()?;
                store.apply(step).await?;
                verifier.require_central()?;
                layout = store.inspect().await?;
                if layout != step.after() {
                    return Err(ScopeError::Conflict.into());
                }
            }
        }
        verifier.require_central()?;
        Ok::<_, laravel::Error>(())
    })
    .await?
}

type InstallFuture = Pin<Box<dyn Future<Output = laravel::Result<()>> + Send>>;
#[derive(Clone)]
struct Installer(Arc<dyn Fn() -> InstallFuture + Send + Sync>);

#[derive(Default)]
struct SchemaAdapters(Vec<Installer>);

impl Installer {
    fn new(verifier: AuthorityVerifier, schema: impl CentralSchema) -> Self {
        let store = Arc::new(schema);
        Self(Arc::new(move || {
            let store = store.clone();
            let verifier = verifier.clone();
            Box::pin(async move { migrate(store.as_ref(), &verifier).await })
        }))
    }
}

/// Registers the package CLI without HTTP ingress. Configure the Tenancy
/// section for read-only application reports. Configure CentralTenancy
/// or supply a custom central schema to enable installation. Bind an authorized FleetConsole separately
/// for fleet operations on builds with SQLite support.
/// When using the HTTP provider as well, leave the console schema unset.
#[derive(Clone, Default)]
pub struct TenancyConsoleProvider {
    installer: Option<Installer>,
}

impl TenancyConsoleProvider {
    #[must_use]
    pub fn with_schema(mut self, verifier: AuthorityVerifier, schema: impl CentralSchema) -> Self {
        self.installer = Some(Installer::new(verifier, schema));
        self
    }
}

impl ServiceProvider for TenancyConsoleProvider {
    fn register(&self, app: &mut Registrar) {
        let adapters = app.builder::<SchemaAdapters>();
        if let Some(installer) = &self.installer {
            adapters.0.push(installer.clone());
        }
        app.commands().add::<Install>();
        #[cfg(feature = "sqlite")]
        {
            use crate::durable::console::commands;
            app.commands()
                .add::<commands::List>()
                .add::<commands::Migrate>()
                .add::<commands::Fresh>()
                .add::<commands::Seed>()
                .add::<crate::durable::console::FleetCommand>()
                .add::<run::Run>();
            run::bind(app);
            central::bind(app);
        }
    }

    #[cfg(feature = "sqlite")]
    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        if let Some(config) = app.config().get::<TenancyConfig>()
            && config.database.central_registry != CentralRegistryMode::HostOwned
        {
            config.validate_host_database(
                app.config().get::<laravel::config::database::Database>(),
                app.config().get::<CentralTenancy>(),
                &app.config().app.base_path,
            )?;
            // All providers have registered, including separate HTTP or console adapters.
            if !app.resolve::<SchemaAdapters>().await?.0.is_empty()
                || app.config().get::<CentralTenancy>().is_some_and(|central| {
                    central.connection.is_some() || !central.install_uids.is_empty()
                })
            {
                return Err(std::io::Error::other(
                    "native staging cannot coexist with an active central schema installer binding",
                )
                .into());
            }
        }
        Ok(())
    }
}

/// Create or upgrade the package's protected fields in central storage.
#[derive(clap::Parser)]
#[command(name = "tenancy:install")]
struct Install;

#[laravel::console::command]
impl Install {
    async fn handle(self) -> laravel::Result<()> {
        let adapters = resolve::<SchemaAdapters>().await.ok();
        let adapters = adapters
            .as_deref()
            .map_or(&[][..], |adapters| adapters.0.as_slice());
        #[cfg(feature = "sqlite")]
        let configured = resolve::<central::ConfiguredInstaller>().await.ok();
        #[cfg(feature = "sqlite")]
        if !adapters.is_empty()
            && configured
                .as_ref()
                .is_some_and(|installer| installer.is_configured())
        {
            return Err(central::InstallError::Ambiguous.into());
        }
        let installer = match adapters {
            [installer] => installer,
            [_, _, ..] => return Err(std::io::Error::other("tenancy:install found multiple central schema adapters; configure exactly one authorized adapter").into()),
            [] => {
                #[cfg(feature = "sqlite")]
                {
                    return configured
                        .ok_or(central::InstallError::Missing)?
                        .run()
                        .await;
                }
                #[cfg(not(feature = "sqlite"))]
                return Err(std::io::Error::other(
                    "tenancy:install requires an authorized schema adapter or an enabled database driver",
                ).into());
            }
        };
        (installer.0)()
            .await
            .map_err(|_| std::io::Error::other("tenancy:install central schema operation denied, failed or unconfirmed; verify operator authority, dedicated central connection, privileges and schema before retrying").into())
    }
}

type Hook = Box<dyn Fn(&Container) -> laravel::Result<()> + Send + Sync>;
struct Feature {
    name: &'static str,
    enabled: bool,
    boot: Hook,
}

/// Register one provider for a dedicated application. Boot never runs DDL.
pub struct TenancyProvider<D, P> {
    gateway: Arc<Gateway<D, P>>,
    features: Vec<Feature>,
    installer: Installer,
}
impl<D: Directory, P: Policy> TenancyProvider<D, P> {
    pub fn new(gateway: Gateway<D, P>, schema: impl CentralSchema) -> Self {
        Self {
            installer: Installer::new(gateway.verifier(), schema),
            gateway: Arc::new(gateway),
            features: vec![],
        }
    }
    #[must_use]
    pub fn feature(
        mut self,
        name: &'static str,
        enabled: bool,
        boot: impl Fn(&Container) -> laravel::Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.features.push(Feature {
            name,
            enabled,
            boot: Box::new(boot),
        });
        self
    }
}
impl<D: Directory, P: Policy> ServiceProvider for TenancyProvider<D, P> {
    fn register(&self, app: &mut Registrar) {
        app.middleware().prepend(Ingress(self.gateway.clone()));
        app.builder::<SchemaAdapters>()
            .0
            .push(self.installer.clone());
        app.commands().add::<Install>();
    }
    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        for (i, f) in self.features.iter().enumerate() {
            if f.name.is_empty()
                || !f
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                || self.features[..i].iter().any(|prior| prior.name == f.name)
            {
                return Err(ScopeError::Conflict.into());
            }
        }
        for feature in &self.features {
            if feature.enabled {
                (feature.boot)(app)?;
            }
        }
        Ok(())
    }
}

/// Optional Laravel schema builder. The host chooses its driver, holds an
/// exclusive maintenance lock and supplies only its trusted central schema.
/// Each operation is one DDL statement. Never infer transactional DDL.
#[cfg(feature = "native-schema")]
impl Migration {
    pub async fn execute(
        self,
        verifier: &AuthorityVerifier,
        schema: laravel::db::schema::Schema<'_>,
    ) -> laravel::Result<()> {
        verifier.require_central()?;
        match self {
            Self::CreateAttributes => {
                schema
                    .create("tenancy_fields", |table| {
                        table.binary("tenant_id").length(512).primary();
                        table.long_text("attributes").nullable();
                    })
                    .await?
            }
            Self::AddCredentialReference => {
                schema
                    .alter("tenancy_fields", |table| {
                        table.long_text("credential_ref").nullable();
                    })
                    .await?
            }
        }
        verifier.require_central()?;
        Ok(())
    }
}
