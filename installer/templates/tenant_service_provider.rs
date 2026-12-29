use laravel::foundation::{Providers, ServiceProvider};
use rust_tenancy_lab::provider::ConfiguredTenancyProvider;

/// Application-owned tenancy extensions belong here.
pub struct TenantServiceProvider;

impl ServiceProvider for TenantServiceProvider {
    fn providers(&self, providers: &mut Providers) {
        // Register the package once. Named extensions are selected in the
        // tenancy configuration and constructed through Laravel's Registrar.
        // Configure .ingress(name, factory) with the application's actual
        // issuer, authoritative directory, membership policy and pipeline.
        // Configure .extension(facility, name, |app, tenancy| { ... }) for
        // database managers, resources, fleet and lifecycle registrations.
        // Configure .with_schema(verifier, authorized_schema) for an explicit
        // central schema adapter; do not register another console provider.
        // NativeStaging is isolated, opened explicitly in trusted central
        // scope via TenancyConfig::open_native_staging; do not bind it as
        // runtime authority, mix it with legacy storage or auto-migrate it.
        providers.add(ConfiguredTenancyProvider::default());
    }

    // Add custom job handlers, listeners and service registrations here.
    // Mount tenant_routes::routes only through the admitted route plan.
    // Run migrations separately; provider boot never changes a schema.
}
