use laravel::{Application, config::Env};
use rust_tenancy_lab::provider::TenancyConsoleProvider;

fn main() -> std::process::ExitCode {
    Application::configure()
        .replace_env(Env::default())
        .with_providers(|providers| {
            providers.add(TenancyConsoleProvider::default());
        })
        .create()
        .run()
}
