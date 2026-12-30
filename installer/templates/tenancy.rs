use laravel::config::{Config, Env};
use rust_tenancy_lab::{
    TenantKeyKind,
    persistent_registry::BuiltinIdGenerator,
    provider::{CentralTenancy, DatabaseAdapter, IdGeneration, TenancyConfig, TenancyProfile},
};
use super::{tenancy_tenant_model::Tenant, tenancy_domain_model::Domain};

/// No tenant or command is authorized until explicitly configured.
pub fn configure(config: &mut Config, _env: &Env) {
    // Postgres requires postgres; MySql and MariaDb require mysql.
    let mut tenancy = TenancyConfig::new(TenancyProfile::new::<Tenant, Domain>(
        DatabaseAdapter::Sqlite,
        TenantKeyKind::Uuid,
        IdGeneration::Builtin(BuiltinIdGenerator::UuidV7),
    ));

    // Existing database names/templates, strategy and generated name policy.
    // The central engine is independent of the tenant engine chosen above.
    // tenancy.database.central_connection = Some("central".into());
    // tenancy.database.central_adapter = Some(DatabaseAdapter::Postgres);
    // HostOwned (default) preserves the existing central authority.
    // tenancy.database.central_registry = rust_tenancy_lab::provider::CentralRegistryMode::NativeStaging;
    // NativeStaging is isolated inspection only; NativeDurable deliberately
    // refuses boot until all real resource and recovery gates pass.
    // tenancy.database.tenant_template = Some("tenant_template".into());
    // Choose named implementations registered in TenantServiceProvider.
    // No HTTP ingress, provisioning, resource or operator authority by default.
    // tenancy.identification = Some(...); // verified hosts and explicit routes
    // tenancy.extensions.push(Selection::new(Facility::Identification, "app"));
    // Add Database, CentralRegistry, Lifecycle, Fleet, Pending, Bootstrapper,
    // Cache, Redis, Filesystem, Sessions, Queue, TenantPreferences, Mail, Urls,
    // Logging, Broadcasting, Search, ResourceSync, Impersonation,
    // Authentication, Monitoring, Frontend, Routes or Feature selections.
    // Additional typed settings for those implementations belong here too.
    tenancy.reports.tenants = vec![];
    tenancy.reports.permissions = vec![];
    tenancy.servers.tenants = vec![];
    config.set(tenancy);
    // Authorize trusted Unix operator UIDs before running tenancy:install.
    // With connection: None, installation uses the named central connection
    // above, or Laravel's configured DB_CONNECTION / DATABASE_URL default.
    // An explicit connection override can use a separate privileged login.
    // Never select the tenant connection. No privileges are granted here.
    config.set(CentralTenancy::default());
}
