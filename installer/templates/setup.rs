//! Application choices. Bind only after explicit protected enrollment.
#![allow(dead_code)]
use laravel::Result;
use rust_tenancy_lab::{
    ConfiguredTenancyProvider, TenancyConfig, TenancyManager, TenantId,
    identification::{Config, Host, Mode, Policy, Route},
    lifecycle::Pipeline,
    persistent_registry::{RegistryRecord, RegistryRevision},
    provider::{Facility, Selection},
    queue::{IdQueue, QueueKeys},
};
use std::{path::Path, time::Duration};

pub enum Provisioning {
    Background,
    Immediate,
    Manual,
}
pub enum Deletion {
    Retire,
    RetainDays(u32),
    Application,
}

// INSTALLER_CHOICES

fn missing() -> std::io::Error {
    std::io::Error::other("complete the application tenancy bindings before serving tenants")
}

/// Invoke authorized handlers with stable operation IDs. Workers must reauthorize
/// and confirm migrations, seeds and allocations before granting access.
pub async fn provision<T>(
    request: T,
    enqueue: impl AsyncFnOnce(T) -> Result<()>,
    initialize: impl AsyncFnOnce(T) -> Result<()>,
    pending: impl AsyncFnOnce(T) -> Result<()>,
) -> Result<()> {
    match PROVISIONING {
        Provisioning::Background => enqueue(request).await,
        Provisioning::Immediate => initialize(request).await,
        Provisioning::Manual => pending(request).await,
    }
}
/// Run in an authorized central scope. Retention never authorizes destruction.
pub async fn retire(
    manager: &TenancyManager,
    revision: &RegistryRevision,
    schedule: impl AsyncFnOnce(RegistryRecord, u32) -> Result<()>,
    application: impl AsyncFnOnce(&RegistryRevision) -> Result<()>,
) -> Result<()> {
    match DELETION {
        Deletion::Application => application(revision).await,
        Deletion::Retire => manager.registry().retire(revision).await.map(drop),
        Deletion::RetainDays(days) => {
            let row = manager.registry().retire(revision).await?;
            schedule(row, days).await
        }
    }
}
fn allowed(host: &str) -> bool {
    if CENTRAL.is_empty() || host.is_empty() || host == CENTRAL || host == ENTRY || host == BASE {
        return false;
    }
    if let Some(label) = host.strip_suffix(BASE).and_then(|s| s.strip_suffix('.')) {
        return METHOD != "domain" && !label.contains('.') && !RESERVED.contains(&label);
    }
    METHOD != "subdomain"
}
/// Verify ownership of every DNS name before calling this function.
pub async fn bind_verified_domains(
    manager: &TenancyManager,
    revision: &RegistryRevision,
    primary: &str,
    aliases: &[&str],
) -> Result<RegistryRecord> {
    let mut names = vec![primary];
    names.extend_from_slice(aliases);
    if names
        .iter()
        .any(|name| name.to_ascii_lowercase() != *name || !allowed(name))
    {
        return Err(missing().into());
    }
    manager.registry().replace_domains(revision, &names).await
}
pub async fn primary_host(manager: &TenancyManager, revision: &RegistryRevision) -> Result<String> {
    manager
        .registry()
        .domains(revision)
        .await?
        .into_iter()
        .next()
        .filter(|host| allowed(host))
        .ok_or_else(|| missing().into())
}
struct Membership<P>(P);
impl<P: Policy> Policy for Membership<P> {
    async fn tenant(&self, request: &laravel::http::Request, id: &TenantId) -> Result<bool> {
        if matches!(METHOD, "domain" | "subdomain" | "either")
            && !request
                .header("host")
                .is_some_and(|s| allowed(&s.to_ascii_lowercase()))
        {
            return Ok(false);
        }
        self.0.tenant(request, id).await
    }
    async fn central(&self, request: &laravel::http::Request) -> Result<bool> {
        self.0.central(request).await
    }
}
/// The protected directory resolves registered full hostnames, including subdomains.
pub fn tenant_route(pattern: &'static str) -> Result<Route> {
    let host = match METHOD {
        "domain" | "subdomain" | "either" => Host::Domain,
        "path" | "header" | "query" if COLUMN == "id" && !ENTRY.is_empty() => Host::Entry,
        _ => return Err(missing().into()),
    };
    if METHOD == "path" && !pattern.starts_with(&format!("/{PATH_PREFIX}/{{tenant}}/")) {
        return Err(missing().into());
    }
    let mut route = Route::new(pattern, Mode::Tenant, host);
    route.header = METHOD == "header";
    route.query = METHOD == "query";
    route.column = COLUMN;
    Ok(route)
}
/// Pair these exact paths and live membership policy with the strict router.
pub fn http<P: Policy>(
    tenancy: &mut TenancyConfig,
    provider: ConfiguredTenancyProvider,
    paths: &[&'static str],
    policy: impl Fn() -> P + Send + Sync + 'static,
) -> Result<ConfiguredTenancyProvider> {
    if CENTRAL.is_empty() || (matches!(METHOD, "either" | "subdomain") && BASE.is_empty()) {
        return Err(missing().into());
    }
    let mut config = Config {
        central: vec![CENTRAL.into()],
        header: HEADER.into(),
        query: QUERY.into(),
        routes: paths
            .iter()
            .map(|p| tenant_route(p))
            .collect::<Result<Vec<_>>>()?,
        ..Config::default()
    };
    if matches!(METHOD, "path" | "header" | "query") {
        config.entries.push(ENTRY.into());
    }
    config.validate().map_err(|_| missing())?;
    tenancy.identification = Some(config);
    Ok(provider.ingress(
        move || Membership(policy()),
        |v| Pipeline::new(v.clone(), vec![]),
    ))
}
/// Fill these inputs from trusted application storage after enrollment. Missing
/// inputs disable the corresponding service. Never copy the central credentials.
#[cfg(unix)]
pub fn service_inputs() -> Result<rust_tenancy_lab::provider::ServiceInputs> {
    Ok(Default::default())
}

pub fn provider(provider: ConfiguredTenancyProvider) -> ConfiguredTenancyProvider {
    #[cfg(unix)]
    let provider = provider.installed_services(service_inputs);
    provider
}

pub fn configure_services(config: &mut laravel::config::Config, tenancy: &mut TenancyConfig) {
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

pub struct Queue<'a> {
    pub keys: QueueKeys,
    pub transport: &'a Path,
    pub register: fn(&mut IdQueue) -> Result<()>,
}
/// Compose one provider in the protected host. Supply only the selected inputs.
/// Cache and session state are process-local. Mount session membership middleware.
#[cfg(unix)]
pub async fn services(
    tenancy: &mut TenancyConfig,
    manager: TenancyManager,
    disk: Option<&Path>,
    session: Option<(laravel::crypt::Encrypter, Duration)>,
    queue: Option<Queue<'_>>,
) -> Result<ConfiguredTenancyProvider> {
    let enabled = |name: &str| SERVICES.contains(&name);
    if enabled("filesystem") != disk.is_some()
        || enabled("sessions") != session.is_some()
        || enabled("queue") != queue.is_some()
    {
        return Err(missing().into());
    }
    let mut provider = ConfiguredTenancyProvider::from_registry(manager)
        .tenant_resources("tenant", enabled("cache"), disk, session)
        .await?;
    if let Some(q) = queue {
        provider = provider
            .queue(
                "tenant",
                "tenant",
                q.keys,
                q.transport,
                |v| Pipeline::new(v.clone(), vec![]),
                q.register,
            )
            .await?;
    }
    for (name, facility) in [
        ("cache", Facility::Cache),
        ("filesystem", Facility::Filesystem),
        ("sessions", Facility::Sessions),
        ("queue", Facility::Queue),
        ("redis", Facility::Redis),
        ("authentication", Facility::Authentication),
        ("mail", Facility::Mail),
        ("broadcasting", Facility::Broadcasting),
        ("search", Facility::Search),
        ("preferences", Facility::TenantPreferences),
        ("monitoring", Facility::Monitoring),
        ("sync", Facility::ResourceSync),
        ("impersonation", Facility::Impersonation),
        ("features", Facility::Feature),
        ("media", Facility::Feature),
        ("tokens", Facility::Feature),
    ] {
        if enabled(name) {
            let implementation = match name {
                "cache" | "filesystem" | "sessions" | "queue" => "tenant",
                _ => name,
            };
            let selection = Selection::new(facility, implementation);
            if !tenancy.extensions.contains(&selection) {
                tenancy.extensions.push(selection);
            }
        }
    }
    Ok(provider)
}
