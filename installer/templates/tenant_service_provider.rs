use laravel::foundation::{Providers, ServiceProvider};
use rust_tenancy_lab::provider::TenancyConsoleProvider;

/// Application-owned tenancy extensions belong here.
pub struct TenantServiceProvider;

impl ServiceProvider for TenantServiceProvider {
    fn providers(&self, providers: &mut Providers) {
        // Keep the package's commands registered through its own provider.
        providers.add(TenancyConsoleProvider::default());
    }

    // Add application-specific config, service registrations or boot hooks
    // here. Tenant HTTP routing and database changes are never implicit.
}
