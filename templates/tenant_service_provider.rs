use laravel::foundation::{Providers, ServiceProvider};
use stero_tenancy::ConfiguredTenancyProvider;

/// See docs/tenancy/application.md for enrollment, allocations and HTTP startup.
pub struct TenantServiceProvider;

impl ServiceProvider for TenantServiceProvider {
    fn providers(&self, providers: &mut Providers) {
        providers.add(ConfiguredTenancyProvider::default());
    }
}
