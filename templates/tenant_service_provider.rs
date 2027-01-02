use laravel::foundation::{Providers, ServiceProvider};
use stero_tenancy::ConfiguredTenancyProvider;

/// Application-owned tenancy extensions belong here.
pub struct TenantServiceProvider;

impl ServiceProvider for TenantServiceProvider {
    fn providers(&self, providers: &mut Providers) {
        // Chain .tenant_migrations("app", operator, targets, tenant_files().into(), backend).
        // Select Facility::Fleet with name "app" in src/config/tenancy.rs.
        // The targets callback receives TenancyManager and returns trusted revisions and operation IDs.
        // Add .ingress(...) here when enabling HTTP identification.
        providers.add(ConfiguredTenancyProvider::default());
    }

    // Add custom job handlers, listeners and service registrations here.
    // Mount tenant_routes::routes only through the admitted route plan.
    // Run migrations separately; provider boot never changes a schema.
}
