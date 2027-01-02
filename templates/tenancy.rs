use super::{tenancy_domain_model::Domain, tenancy_tenant_model::Tenant};
use laravel::config::{Config, Env};
use stero_tenancy::{DatabaseAdapter, TenancyConfig};

/// Laravel's configured default is central. No tenant or operator has access by default.
pub fn configure(config: &mut Config, _env: &Env) {
    let mut tenancy =
        TenancyConfig::text::<Tenant, Domain>(DatabaseAdapter::Sqlite, Tenant::id_generation());
    if let Some(path) = _env.get::<String>("TENANCY_MIGRATIONS_PATH") {
        tenancy.tenant_migrations_path = path;
    }
    config.set(tenancy);
}
