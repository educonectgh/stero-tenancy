use super::Report;
use laravel::config::{Config, Env};
use rust_tenancy_lab::provider::{RunPermission, Tenancy};

pub fn configure(config: &mut Config, env: &Env) {
    config.set(Tenancy {
        servers: vec![],
        tenants: vec![
            (
                "school-a".into(),
                env.get::<String>("SCHOOL_A_DB").unwrap_or_default().into(),
            ),
            (
                "school-b".into(),
                env.get::<String>("SCHOOL_B_DB").unwrap_or_default().into(),
            ),
        ],
        permissions: vec![RunPermission::new::<Report>(
            1000,
            "school-a",
            &["--label", "Morning report"],
        )],
    });
}
