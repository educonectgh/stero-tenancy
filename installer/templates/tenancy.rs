use laravel::config::{Config, Env};
use rust_tenancy_lab::provider::Tenancy;

/// No tenant or command is authorized until explicitly configured.
pub fn configure(config: &mut Config, _env: &Env) {
    // Replace the unselected profile with TenancyProfile::new::<YourTenant,
    // YourDomain>(adapter, key_kind, id_generation). See docs/TENANCY_CONFIG.md.
    // The tenant engine is independent of the central database connection.
    config.set(rust_tenancy_lab::provider::TenancyProfile::default());
    config.set(Tenancy {
        tenants: vec![],
        permissions: vec![],
    });
}
