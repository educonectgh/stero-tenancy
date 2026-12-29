//! Application-wide configuration and explicit, typed service registration.
//! A selected facility must have a matching registered implementation. The
//! package never treats a configuration setting as an authorization grant.

use super::{DatabaseAdapter, ServerTenancy, Tenancy, TenancyConsoleProvider, TenancyProfile};
use crate::{
    Authority, ScopeError,
    identification::{self, Directory, Gateway, Ingress, Policy},
    lifecycle::Pipeline,
};
use laravel::{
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
    pub tenant_template: Option<String>,
    pub strategy: DatabaseStrategy,
    pub prefix: String,
    pub suffix: String,
}

impl Default for DatabaseSettings {
    fn default() -> Self {
        Self {
            central_connection: None,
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
    Identification,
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
        Self { facility, implementation: implementation.into() }
    }
}

/// One application configuration for the package. No features are enabled
/// implicitly and no database or authority is inferred from a default login.
#[derive(Clone)]
pub struct TenancyConfig {
    pub identity: TenancyProfile,
    pub database: DatabaseSettings,
    pub identification: Option<identification::Config>,
    pub reports: Tenancy,
    pub servers: ServerTenancy,
    /// Ordered, explicitly enabled service/behavior implementations.
    pub extensions: Vec<Selection>,
}

impl TenancyConfig {
    pub fn new(identity: TenancyProfile) -> Self {
        Self {
            identity,
            database: DatabaseSettings::default(),
            identification: None,
            reports: Tenancy { tenants: vec![], permissions: vec![] },
            servers: ServerTenancy::default(),
            extensions: vec![],
        }
    }

    pub fn enabled(&self, facility: Facility) -> bool {
        self.extensions.iter().any(|entry| entry.facility == facility)
    }

    pub fn validate(&self) -> laravel::Result<()> {
        let adapter = self.identity.database_adapter()?;
        let mut selected = HashSet::new();
        let mut single = HashSet::new();
        for entry in &self.extensions {
            if !label(&entry.implementation) || !selected.insert(entry) {
                return Err(invalid("invalid or duplicate tenancy implementation selection"));
            }
            if !matches!(entry.facility, Facility::Bootstrapper | Facility::Feature)
                && !single.insert(entry.facility)
            {
                return Err(invalid("select only one implementation for each tenancy facility"));
            }
        }
        if self.database.strategy != DatabaseStrategy::Dedicated
            && (adapter != DatabaseAdapter::Postgres || !self.enabled(Facility::Database))
        {
            return Err(invalid("shared PostgreSQL strategy requires a configured PostgreSQL database implementation"));
        }
        if self.database.strategy != DatabaseStrategy::Dedicated
            && (!self.reports.tenants.is_empty() || !self.servers.tenants.is_empty())
        {
            return Err(invalid("static report bindings require dedicated databases"));
        }
        if self.database.central_connection.as_deref().is_some_and(str::is_empty)
            || self.database.tenant_template.as_deref().is_some_and(str::is_empty)
            || self.database.central_connection.is_some()
                && self.database.central_connection == self.database.tenant_template
            || !self.database.prefix.bytes().chain(self.database.suffix.bytes())
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(invalid("invalid or overlapping central and tenant connection settings"));
        }
        if self.database.tenant_template.is_some() && !self.enabled(Facility::Database) {
            return Err(invalid("tenant template requires a registered database implementation"));
        }
        match (&self.identification, self.enabled(Facility::Identification)) {
            (Some(config), true) => config.validate().map_err(|_| invalid("invalid tenancy identification settings"))?,
            (None, false) => {},
            _ => return Err(invalid("identification settings and implementation must be enabled together")),
        }
        if self.enabled(Facility::Routes) && self.identification.is_none() {
            return Err(invalid("tenant routes require authorized identification"));
        }
        if self.enabled(Facility::Redis) && !cfg!(feature = "redis") {
            return Err(invalid("enable the redis Cargo feature for Redis tenancy"));
        }
        if adapter != DatabaseAdapter::Sqlite && !self.reports.tenants.is_empty() {
            return Err(invalid("SQLite report paths conflict with the selected adapter"));
        }
        for (_, connection) in &self.servers.tenants {
            if adapter == DatabaseAdapter::Sqlite {
                return Err(invalid("server report bindings conflict with SQLite"));
            }
            adapter.validate_connection(connection)?;
        }
        Ok(())
    }
}

type Factory = dyn Fn(&mut Registrar, &TenancyConfig) -> laravel::Result<()> + Send + Sync;
struct Extension {
    selection: Selection,
    register: Box<Factory>,
    ingress: bool,
}

/// Package provider for an application-owned tenancy provider. Registration
/// occurs only after the entire configuration and factory list are checked.
/// Register service constructors, not DDL, in extension callbacks.
#[derive(Default)]
pub struct ConfiguredTenancyProvider {
    extensions: Vec<Extension>,
}

struct RegistrationResult(Option<&'static str>);

impl ConfiguredTenancyProvider {
    #[must_use]
    pub fn extension(
        mut self,
        facility: Facility,
        name: impl Into<String>,
        register: impl Fn(&mut Registrar, &TenancyConfig) -> laravel::Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.extensions.push(Extension { selection: Selection::new(facility, name), register: Box::new(register), ingress: false });
        self
    }

    /// Configure the actual early gateway using the application's trusted
    /// directory, policy, issuer and execution-local pipeline factory.
    #[must_use]
    pub fn ingress<D: Directory, P: Policy>(
        mut self,
        name: impl Into<String>,
        factory: impl Fn(&TenancyConfig) -> laravel::Result<(Authority, D, P, Pipeline)> + Send + Sync + 'static,
    ) -> Self {
        let register = move |app: &mut Registrar, settings: &TenancyConfig| {
            let config = settings.identification.clone().ok_or(ScopeError::Missing)?;
            let (issuer, directory, policy, pipeline) = factory(settings)?;
            let gateway = Gateway::new(issuer, directory, policy, config, pipeline)
                .map_err(|_| ScopeError::Conflict)?;
            app.middleware().prepend(Ingress(Arc::new(gateway)));
            Ok(())
        };
        self.extensions.push(Extension {
            selection: Selection::new(Facility::Identification, name),
            register: Box::new(register),
            ingress: true,
        });
        self
    }

    fn selected(&self, config: &TenancyConfig) -> laravel::Result<Vec<&Extension>> {
        config.validate()?;
        let mut known = HashSet::new();
        for extension in &self.extensions {
            if !label(&extension.selection.implementation) || !known.insert(&extension.selection)
                || (extension.selection.facility == Facility::Identification && !extension.ingress) {
                return Err(invalid("invalid or duplicate tenancy implementation registration"));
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
        let config = app.config().get::<TenancyConfig>().cloned();
        let result = match config {
            None if self.extensions.is_empty() => Ok(()), // legacy generated host
            None => Err(invalid("missing TenancyConfig")),
            Some(config) => {
                if app.config().get::<Tenancy>().is_some()
                    || app.config().get::<ServerTenancy>().is_some()
                    || app.config().get::<TenancyProfile>().is_some()
                {
                    Err(invalid("remove legacy report/profile sections when using TenancyConfig"))
                } else {
                    self.selected(&config).and_then(|selected| {
                        for extension in selected {
                            (extension.register)(app, &config)?;
                        }
                        Ok(())
                    })
                }
            }
        };
        // Registrar's native register hook is infallible. Refuse boot before
        // handling requests or commands if registration could not complete.
        app.instance(RegistrationResult(result.err().map(|_| "tenancy configuration or extension registration rejected; check selected facilities, feature flags and provider bindings")));
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        if let Some(message) = app.resolve::<RegistrationResult>().await?.0 {
            return Err(invalid(message));
        }
        Ok(())
    }
}

fn invalid(message: &'static str) -> laravel::Error {
    std::io::Error::other(message).into()
}

fn label(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64
        && value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
