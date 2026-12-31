//! Services for published applications. Registration must work before enrollment.
use super::{ConfiguredTenancyProvider, Facility, run::OpenRegistry};
use crate::{
    ScopeError, TenancyManager,
    queue::{IdQueue, QueueKeys},
    resources::{Disk, Sessions, Store},
};
#[cfg(feature = "sqlite")]
use crate::{
    lifecycle::Pipeline,
    queue::{GuardedDriver, SqliteTransport},
};
use laravel::{Result, container::Registrar, crypt::Encrypter};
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

pub(super) struct Services {
    pub(super) store: Option<Store>,
    pub(super) disk: Option<Arc<Disk>>,
    pub(super) sessions: Option<Arc<Sessions>>,
}

struct InstalledStore(Store);

pub(super) fn bind(app: &mut Registrar) {
    app.singleton(|app| async move {
        let manager = &app.resolve::<OpenRegistry>().await?.0;
        manager
            .central(async {
                Ok(InstalledStore(Store::bound_memory(
                    manager.runtime().registry().clone(),
                    "tenant",
                )?))
            })
            .await
    });
}

#[cfg(feature = "sqlite")]
struct InstalledQueue {
    service: Arc<IdQueue>,
    driver: GuardedDriver<SqliteTransport>,
}

#[cfg(feature = "sqlite")]
impl InstalledQueue {
    async fn open(manager: &TenancyManager, inputs: fn() -> Result<ServiceInputs>) -> Result<Self> {
        manager
            .central(async {
                let q = inputs()?.queue.ok_or(ScopeError::Missing)?;
                if manager.registry().is_registry_file(&q.transport)? {
                    return Err(ScopeError::Conflict.into());
                }
                let mut service =
                    IdQueue::new(manager.runtime(), q.keys, "tenant".into(), "tenant".into())?;
                service.bootstrap(Pipeline::new(manager.issuer().verifier(), vec![])?)?;
                (q.register)(&mut service)?;
                let service = Arc::new(service);
                let driver = service.sqlite_driver(&q.transport).await?;
                Ok(Self { service, driver })
            })
            .await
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
            .map(|(key, ttl)| sessions(store.clone(), key, ttl))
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
        })
    }
}

fn sessions(store: Store, key: Encrypter, ttl: Duration) -> Result<Sessions> {
    Sessions::new(store, key, "__Host-tenancy", "tenant", None, ttl)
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
                match facility {
                    Facility::Cache => {
                        app.singleton(|app| async move {
                            Ok(app.resolve::<InstalledStore>().await?.0.clone())
                        });
                    }
                    Facility::Filesystem => {
                        app.singleton(move |app| async move {
                            let manager = &app.resolve::<OpenRegistry>().await?.0;
                            manager
                                .central(async {
                                    let path = inputs()?.disk.ok_or(ScopeError::Missing)?;
                                    Ok(Arc::new(Disk::bound_new(
                                        manager.runtime().registry().clone(),
                                        &path,
                                        "tenant",
                                        "files",
                                    )?))
                                })
                                .await
                        });
                    }
                    Facility::Sessions => {
                        app.singleton(move |app| async move {
                            let store = app.resolve::<InstalledStore>().await?.0.clone();
                            let manager = &app.resolve::<OpenRegistry>().await?.0;
                            manager
                                .central(async {
                                    let (key, ttl) =
                                        inputs()?.session.ok_or(ScopeError::Missing)?;
                                    Ok(Arc::new(sessions(store, key, ttl)?))
                                })
                                .await
                        });
                    }
                    #[cfg(feature = "sqlite")]
                    Facility::Queue => {
                        let expected = laravel::config::queue::ConnectionConfig::custom("tenant")
                            .queue("tenant");
                        if app.config().queue.connections.get("tenant") != Some(&expected.into()) {
                            return Err(ScopeError::Conflict.into());
                        }
                        app.singleton(move |app| async move {
                            InstalledQueue::open(&app.resolve::<OpenRegistry>().await?.0, inputs)
                                .await
                        });
                        app.singleton(|app| async move {
                            Ok(app.resolve::<InstalledQueue>().await?.service.clone())
                        });
                        app.queue().extend("tenant", |app, definition| async move {
                            if definition.name() != "tenant" {
                                return Err(ScopeError::Conflict.into());
                            }
                            Ok(app.resolve::<InstalledQueue>().await?.driver.clone())
                        });
                    }
                    #[cfg(not(feature = "sqlite"))]
                    Facility::Queue => {
                        return Err(std::io::Error::other(
                            "The installed queue requires the sqlite feature",
                        )
                        .into());
                    }
                    _ => unreachable!(),
                }
                Ok(())
            });
        }
        self
    }
}
