impl TenantServiceProvider {
    /// Serve this router on the tenant listener only. Supply live membership at startup.
    pub async fn tenant_router<P: stero_tenancy::identification::Policy>(
        config: &laravel::config::Config,
        hosts: Vec<String>,
        policy: impl Fn() -> P + Send + Sync + 'static,
    ) -> laravel::Result<laravel::axum::Router> {
        use stero_tenancy::{TenancyConfig, provider::Facility};
        let mut config = config.clone();
        let mut settings = config.section::<TenancyConfig>().clone();
        let manager = settings
            .open_registry(&config.database, &config.app.base_path)
            .await?;
        settings
            .extensions
            .retain(|s| s.facility != Facility::Fleet);
        let inputs = setup::service_inputs()?;
        let transport;
        let queue = if let Some(q) = inputs.queue {
            transport = q.transport;
            Some(setup::Queue {
                keys: q.keys,
                transport: &transport,
                register: q.register,
            })
        } else {
            None
        };
        let provider = setup::services(
            &mut settings,
            manager,
            inputs.disk.as_deref(),
            inputs.session,
            queue,
        )
        .await?;
        let provider = setup::http(&mut settings, provider, &["/"], policy)?;
        config.set(settings);
        let app = laravel::Application::configure()
            .with_config(move |c, _| *c = config)
            .with_providers(move |p| {
                p.add(provider);
            })
            .with_middleware(move |m, _| {
                m.trust_hosts(hosts);
            })
            .with_routing(|routing, _| {
                routing.routes(super::tenant_routes::routes);
            })
            .create();
        stero_tenancy::identification::strict_router(app).await
    }
}
