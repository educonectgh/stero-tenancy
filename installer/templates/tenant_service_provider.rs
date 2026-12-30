use laravel::foundation::{Providers, ServiceProvider};
use rust_tenancy_lab::ConfiguredTenancyProvider;

/// Application-owned tenancy extensions belong here.
pub struct TenantServiceProvider;

impl ServiceProvider for TenantServiceProvider {
    fn providers(&self, providers: &mut Providers) {
        // Add .ingress(...) here when enabling HTTP identification.
        providers.add(ConfiguredTenancyProvider::default());
    }

    // Add custom job handlers, listeners and service registrations here.
    // Mount tenant_routes::routes only through the admitted route plan.
    // Run migrations separately; provider boot never changes a schema.
}
