use laravel::config::{Config, Env};
use rust_tenancy_lab::provider::{CentralTenancy, Tenancy};

/// No tenant or command is authorized until explicitly configured.
pub fn configure(config: &mut Config, _env: &Env) {
    config.set(Tenancy {
        tenants: vec![],
        permissions: vec![],
    });
    // Explicitly designate an existing central database and trusted Unix
    // operator UIDs before running the application's tenancy:install.
    config.set(CentralTenancy::default());
}
