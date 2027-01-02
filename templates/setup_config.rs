// Installer choices remain in the single application-owned config file.
#[allow(dead_code)]
pub enum Provisioning {
    Background,
    Immediate,
    Manual,
}
#[allow(dead_code)]
pub enum Deletion {
    Retire,
    RetainDays(u32),
    Application,
}

// INSTALLER_CHOICES

fn configure_services(config: &mut Config, tenancy: &mut TenancyConfig) {
    use stero_tenancy::provider::{Facility, Selection};

    for (name, facility) in [
        ("cache", Facility::Cache),
        ("filesystem", Facility::Filesystem),
        ("sessions", Facility::Sessions),
        ("queue", Facility::Queue),
    ] {
        if SERVICES.contains(&name) {
            tenancy.extensions.push(Selection::new(facility, "tenant"));
        }
    }
    if SERVICES.contains(&"queue") {
        config
            .queue
            .connections
            .entry("tenant".into())
            .or_insert_with(|| {
                laravel::config::queue::ConnectionConfig::custom("tenant")
                    .queue("tenant")
                    .into()
            });
    }
}
