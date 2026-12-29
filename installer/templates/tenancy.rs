use laravel::config::{Config, Env};
use rust_tenancy_lab::provider::Tenancy;

/// No tenant or command is authorized until explicitly configured.
pub fn configure(config: &mut Config, _env: &Env) {
    config.set(Tenancy {
        tenants: vec![],
        permissions: vec![],
    });
}
