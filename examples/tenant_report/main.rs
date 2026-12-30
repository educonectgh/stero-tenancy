use laravel::{
    Application,
    console::{Console, clap},
    container::Inject,
};
use rust_tenancy_lab::{
    current_tenant,
    provider::{ConfiguredTenancyProvider, ConfiguredTenantConnection},
};

#[path = "config/tenancy.rs"]
mod tenancy;

#[derive(laravel::db::FromRow)]
struct Record {
    marker: String,
}

#[derive(clap::Parser)]
#[command(name = "school:report")]
struct Report {
    #[arg(long)]
    label: String,
}

#[laravel::console::command]
impl Report {
    async fn handle(
        self,
        db: Inject<ConfiguredTenantConnection>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let record = db
            .find::<Record>("records", 1)
            .await?
            .ok_or_else(|| std::io::Error::other("missing record"))?;
        console.line(format!(
            "{} {} {}",
            self.label,
            current_tenant()?.as_str(),
            record.marker
        ));
        Ok(())
    }
}

fn main() -> std::process::ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(ConfiguredTenancyProvider::default());
        })
        .with_config(tenancy::configure)
        .create()
        .run()
}
