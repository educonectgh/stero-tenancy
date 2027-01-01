use laravel::foundation::{Providers, ServiceProvider};
use stero_tenancy::ConfiguredTenancyProvider;

/// Application-owned tenancy extensions belong here.
pub struct TenantServiceProvider;

impl ServiceProvider for TenantServiceProvider {
    fn providers(&self, providers: &mut Providers) {
        // For migrations chain .fleet("app", crate::operations::fleet) here.
        // Select Facility::Fleet with name "app" in src/config/tenancy.rs.
        // The factory receives TenancyManager and returns an authorized FleetConsole.
        // Add .ingress(...) here when enabling HTTP identification.
        providers.add(ConfiguredTenancyProvider::default());
    }

    // Add custom job handlers, listeners and service registrations here.
    // Mount tenant_routes::routes only through the admitted route plan.
    // Run migrations separately; provider boot never changes a schema.
}
