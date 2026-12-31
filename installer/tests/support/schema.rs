// Only used with the separate PostgreSQL schema fixture.
#[tokio::test]
async fn schema_schools() -> Result<()> {
    use crate::app::tenancy_config::setup::TenantSchemas;
    use rust_tenancy_lab::durable::run_durable_tenant;
    let app = crate::configure().create();
    let config = app.config();
    let manager = config
        .section::<TenancyConfig>()
        .open_registry(&config.database, &std::env::current_dir()?)
        .await?;
    manager
        .central(async {
            for value in [A, B] {
                manager
                    .registry()
                    .create(&id(value), &TenantMetadata::default())
                    .await?;
                manager.refresh(&id(value)).await?;
            }
            Ok(())
        })
        .await?;
    let assignments = [(A, "a"), (B, "b")].map(|(value, key)| {
        (
            id(value),
            key.to_owned(),
            pg().database("tenancy_schemas")
                .username(format!("schema_{key}_user"))
                .password(format!("fixture-schema-{key}")),
            format!("tenant_{key}"),
        )
    });
    let catalog = TenantSchemas.open(&manager, assignments.into()).await?;
    for (value, other, marker) in [(A, "b", "schema-A"), (B, "a", "schema-B")] {
        let grant = manager
            .central(async { Ok(manager.authorize(manager.observe(&id(value)).await?)?) })
            .await?;
        run_durable_tenant(grant, async {
            assert!(catalog.connection(other).is_err());
            let row = catalog
                .current()?
                .find::<Record>("records", 1)
                .await?
                .unwrap();
            assert_eq!(row.marker, marker);
            Ok(())
        })
        .await?;
    }
    Ok(())
}
