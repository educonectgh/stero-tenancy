use super::{tenancy_domain_model::Domain, tenancy_tenant_model::Tenant};
use laravel::config::{Config, Env};
use rust_tenancy_lab::{DatabaseAdapter, TenancyConfig};

/// Laravel's configured default is central. No tenant or operator has access by default.
pub fn configure(config: &mut Config, _env: &Env) {
    let tenancy = TenancyConfig::uuid::<Tenant, Domain>(DatabaseAdapter::Sqlite);
    config.set(tenancy);
}
