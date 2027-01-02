use super::{tenancy_domain_model::Domain, tenancy_tenant_model::Tenant};
use laravel::config::{Config, Env};
use stero_tenancy::{DatabaseAdapter, TenancyConfig};

/// Laravel's configured default is central. No tenant or operator has access by default.
pub fn configure(config: &mut Config, _env: &Env) {
    let mut tenancy = TenancyConfig::uuid::<Tenant, Domain>(DatabaseAdapter::Sqlite);
    tenancy.tenant_migrations_path = "database/migrations/tenant".into();
    tenancy.database.central_connection = _env.get("TENANCY_CENTRAL_CONNECTION");
    tenancy.writer_connection = _env.get("TENANCY_WRITER_CONNECTION");
    if let Some(path) = _env.get::<String>("TENANCY_PROTECTION_DIRECTORY") {
        tenancy.protection_directory = path.into();
    }
    // Configure trusted operators and allocations here. See docs/tenancy/application.md.
    config.set(tenancy);
}
