/// Only use approved tenant IDs, distinct roles and pre-provisioned schemas.
#[derive(Clone)]
pub struct TenantSchemas;
impl TenantSchemas {
    pub async fn open(
        &self,
        manager: &TenancyManager,
        entries: Vec<(
            TenantId,
            String,
            laravel::config::database::PostgresOptions,
            String,
        )>,
    ) -> Result<stero_tenancy::database::TenantDatabases> {
        if entries.is_empty() {
            return Err(missing().into());
        }
        manager
            .central(async {
                stero_tenancy::database::TenantDatabases::postgres_schema_native(manager, entries)
                    .await
            })
            .await
    }
}
pub fn schema_provider(provider: ConfiguredTenancyProvider) -> ConfiguredTenancyProvider {
    provider.extension(Facility::Database, "tenant-schema", |app, _| {
        app.instance(TenantSchemas);
        Ok(())
    })
}
