//! Services for published applications. Registration must work before enrollment.
use super::{ConfiguredTenancyProvider, Facility, run::Runtime};
use crate::{
    ScopeError, TenancyManager,
    lifecycle::Pipeline,
    queue::{GuardedDriver, IdQueue, QueueKeys, SqliteTransport},
    resources::{Disk, Sessions, Store},
};
use laravel::{Result, crypt::Encrypter};
use std::{path::PathBuf, sync::Arc, time::Duration};

pub struct QueueInputs {
    pub keys: QueueKeys,
    pub transport: PathBuf,
    pub register: fn(&mut IdQueue) -> Result<()>,
}

/// Trusted application inputs. An absent input leaves that service unavailable.
#[derive(Default)]
pub struct ServiceInputs {
    pub disk: Option<PathBuf>,
    pub session: Option<(Encrypter, Duration)>,
    pub queue: Option<QueueInputs>,
}

#[derive(Default)]
pub(super) struct Installed {
    factory: Option<fn() -> Result<ServiceInputs>>,
    cache: bool,
    disk: bool,
    sessions: bool,
    queue: bool,
}

#[derive(Default)]
pub(super) struct Services {
    pub(super) store: Option<Store>,
    pub(super) disk: Option<Arc<Disk>>,
    pub(super) sessions: Option<Arc<Sessions>>,
    queue: Option<Arc<IdQueue>>,
    driver: Option<GuardedDriver<SqliteTransport>>,
}

impl Installed {
    // Called once in the protected runtime's central scope, before tenant dispatch.
    pub(super) async fn prepare(&self, manager: &TenancyManager) -> Result<Services> {
        let Some(factory) = self.factory else {
            return Ok(Services::default());
        };
        let inputs = factory()?;
        if inputs.disk.is_some() && !self.disk
            || inputs.session.is_some() && !self.sessions
            || inputs.queue.is_some() && !self.queue
        {
            return Err(ScopeError::Conflict.into());
        }
        let mut services = Services::resources(
            manager,
            "tenant",
            self.cache,
            inputs.disk.as_deref(),
            inputs.session,
        )?;
        if let Some(q) = inputs.queue {
            if manager.registry().is_registry_file(&q.transport)? {
                return Err(ScopeError::Conflict.into());
            }
            let mut service =
                IdQueue::new(manager.runtime(), q.keys, "tenant".into(), "tenant".into())?;
            service.bootstrap(Pipeline::new(manager.issuer().verifier(), vec![])?)?;
            (q.register)(&mut service)?;
            let service = Arc::new(service);
            services.driver = Some(service.sqlite_driver(&q.transport).await?);
            services.queue = Some(service);
        }
        Ok(services)
    }
}

impl Services {
    pub(super) fn resources(
        manager: &TenancyManager,
        name: &str,
        cache: bool,
        disk: Option<&std::path::Path>,
        session: Option<(Encrypter, Duration)>,
    ) -> Result<Self> {
        let registry = manager.runtime().registry().clone();
        let store = Store::bound_memory(registry.clone(), name)?;
        let sessions = session
            .map(|(key, ttl)| {
                Sessions::new(store.clone(), key, "__Host-tenancy", "tenant", None, ttl)
            })
            .transpose()?
            .map(Arc::new);
        let disk = disk
            .map(|path| Disk::bound_new(registry, path, name, "files"))
            .transpose()?
            .map(Arc::new);
        Ok(Self {
            store: cache.then_some(store),
            sessions,
            disk,
            ..Self::default()
        })
    }
}

impl ConfiguredTenancyProvider {
    /// Register selected factories without opening a database on boot. Explicit
    /// registry hosts use tenant_resources and queue during trusted composition.
    pub fn installed_services(mut self, inputs: fn() -> Result<ServiceInputs>) -> Self {
        let explicit = self.native.is_some();
        for facility in [
            Facility::Cache,
            Facility::Filesystem,
            Facility::Sessions,
            Facility::Queue,
        ] {
            self = self.extension(facility, "tenant", move |app, _| {
                if explicit {
                    return Err(ScopeError::Conflict.into());
                }
                let plan = app.builder::<Installed>();
                plan.factory = Some(inputs);
                match facility {
                    Facility::Cache => {
                        plan.cache = true;
                        app.singleton(|app| async move {
                            app.resolve::<Runtime>()
                                .await?
                                .services
                                .store
                                .clone()
                                .ok_or(ScopeError::Missing.into())
                        });
                    }
                    Facility::Filesystem => {
                        plan.disk = true;
                        app.singleton(|app| async move {
                            app.resolve::<Runtime>()
                                .await?
                                .services
                                .disk
                                .clone()
                                .ok_or(ScopeError::Missing.into())
                        });
                    }
                    Facility::Sessions => {
                        plan.sessions = true;
                        app.singleton(|app| async move {
                            app.resolve::<Runtime>()
                                .await?
                                .services
                                .sessions
                                .clone()
                                .ok_or(ScopeError::Missing.into())
                        });
                    }
                    Facility::Queue => {
                        plan.queue = true;
                        let expected = laravel::config::queue::ConnectionConfig::custom("tenant")
                            .queue("tenant");
                        if app.config().queue.connections.get("tenant") != Some(&expected.into()) {
                            return Err(ScopeError::Conflict.into());
                        }
                        app.singleton(|app| async move {
                            app.resolve::<Runtime>()
                                .await?
                                .services
                                .queue
                                .clone()
                                .ok_or(ScopeError::Missing.into())
                        });
                        app.queue().extend("tenant", |app, definition| async move {
                            if definition.name() != "tenant" {
                                return Err(ScopeError::Conflict.into());
                            }
                            app.resolve::<Runtime>()
                                .await?
                                .services
                                .driver
                                .clone()
                                .ok_or(ScopeError::Missing.into())
                        });
                    }
                    _ => unreachable!(),
                }
                Ok(())
            });
        }
        self
    }
}
