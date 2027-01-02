use super::Report;
use laravel::config::{
    Config, Env,
    database::{ConnectionConfig, SqliteOptions},
};
use stero_tenancy::provider::{DatabaseAdapter, RunPermission, Tenancy, TenancyConfig};

#[path = "../../../templates/domain.rs"]
mod domain;
#[path = "../../../templates/tenant.rs"]
mod tenant;

const A: &str = "00000000-0000-4000-8000-000000000001";
const B: &str = "00000000-0000-4000-8000-000000000002";

pub fn configure(config: &mut Config, env: &Env) {
    let mut settings = TenancyConfig::text::<tenant::Tenant, domain::Domain>(
        DatabaseAdapter::Sqlite,
        tenant::Tenant::id_generation(),
    );
    if let (Some(central), Some(protection), Some(a), Some(b)) = (
        env.get::<String>("SCHOOL_CENTRAL_DB"),
        env.get::<String>("SCHOOL_PROTECTION"),
        env.get::<String>("SCHOOL_A_DB"),
        env.get::<String>("SCHOOL_B_DB"),
    ) {
        settings.database.central_connection = Some("central".into());
        settings.protection_directory = protection.into();
        config.database.add_connection(
            "central",
            ConnectionConfig::sqlite(SqliteOptions::new().filename(central)),
        );
        settings.reports = Tenancy {
            servers: vec![],
            tenants: vec![(A.into(), a.into()), (B.into(), b.into())],
            permissions: vec![RunPermission::new::<Report>(
                1000,
                A,
                &["--label", "Morning report"],
            )],
        };
    }
    config.set(settings);
}
