use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use laravel::{
    Application,
    config::{
        Env,
        database::{ConnectionConfig, Database, SqliteOptions},
    },
    db::{Connection, DatabaseManager},
    event::Event,
};
use stero_tenancy::{
    Authority, TenantId,
    events::{CreatingTenant, SavingTenant, TenantCreated, TenantSaved},
    persistent_registry::{
        CentralRegistry, RegistryError, SqliteRegistry, TenantIdGenerator, TenantMetadata,
        native::{NativeProtection, NativeRegistry, StoreFormat},
    },
    run_central,
};

#[path = "../../templates/create_domains.rs"]
mod create_domains;
#[path = "../../templates/create_tenants.rs"]
mod create_tenants;

#[tokio::test]
async fn standalone_sqlite_creation_events() -> laravel::Result<()> {
    let (_dir, issuer, registry, probe) = standalone_sqlite_registry().await?;
    exercise(&issuer, &registry, &probe, true).await
}

pub(super) async fn standalone_sqlite_registry()
-> laravel::Result<(tempfile::TempDir, Authority, SqliteRegistry, Connection)> {
    let dir = tempfile::tempdir()?;
    let issuer = Authority::new();
    let path = dir.path().join("central.sqlite");
    let registry = run_central(
        issuer.grant_central()?,
        SqliteRegistry::create_sqlite(&issuer.verifier(), &path),
    )
    .await??;
    Ok((dir, issuer, registry, connect(&config(&path))?))
}

#[tokio::test]
async fn native_sqlite_creation_events() -> laravel::Result<()> {
    let (_dir, issuer, registry, probe) = native_sqlite_registry().await?;
    exercise(&issuer, &registry, &probe, false).await
}

pub(super) async fn native_sqlite_registry()
-> laravel::Result<(tempfile::TempDir, Authority, NativeRegistry, Connection)> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let issuer = Authority::new();
    let path = dir.path().join("central.sqlite");
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let config = config(&path);
    let probe = connect(&config)?;
    create_tenants::migrate(&probe).await?;
    create_domains::migrate(&probe).await?;
    let protection = NativeProtection::provision(&dir.path().join("owner"), None)?;
    let registry = run_central(
        issuer.grant_central()?,
        StoreFormat::Identity.initialize(&protection, &issuer.verifier(), &config, &[]),
    )
    .await??;
    Ok((dir, issuer, registry, probe))
}

fn config(path: &std::path::Path) -> ConnectionConfig {
    ConnectionConfig::sqlite(SqliteOptions::new().filename(path).create_if_missing(false))
}

fn connect(config: &ConnectionConfig) -> laravel::Result<Connection> {
    DatabaseManager::new(&Database::default(), ".").connect(config.clone())
}

struct FixedId {
    id: TenantId,
    attempts: AtomicUsize,
}

impl FixedId {
    fn new(key: &str) -> laravel::Result<Self> {
        Ok(Self {
            id: key.parse()?,
            attempts: AtomicUsize::new(0),
        })
    }
}

impl TenantIdGenerator for FixedId {
    fn generate(&self) -> Result<TenantId, RegistryError> {
        self.attempts.fetch_add(1, Ordering::Relaxed);
        Ok(self.id.clone())
    }
}

type Delivery = (&'static str, TenantId, i64, i64);

struct RecordEvents {
    probe: Connection,
    count_query: &'static str,
    deliveries: Mutex<Vec<Delivery>>,
}

impl RecordEvents {
    async fn record(
        &self,
        name: &'static str,
        id: &TenantId,
        revision: i64,
    ) -> laravel::Result<()> {
        let rows = self
            .probe
            .query(self.count_query)
            .scalar::<i64>()
            .await?
            .unwrap();
        self.deliveries
            .lock()
            .unwrap()
            .push((name, id.clone(), revision, rows));
        Ok(())
    }

    fn assert_deliveries(&self, id: &TenantId, expected: &[(&str, i64)]) {
        let actual = std::mem::take(&mut *self.deliveries.lock().unwrap());
        assert_eq!(
            actual,
            expected
                .iter()
                .map(|(name, rows)| (*name, id.clone(), 1, *rows))
                .collect::<Vec<_>>()
        );
    }
}

async fn exercise(
    issuer: &Authority,
    registry: &impl CentralRegistry,
    probe: &Connection,
    standalone_sqlite: bool,
) -> laravel::Result<()> {
    let (count_query, reject_commit_query) = if standalone_sqlite {
        (
            "SELECT COUNT(*) FROM tenancy_registry",
            "CREATE TRIGGER reject_commit AFTER INSERT ON tenancy_registry BEGIN INSERT INTO commit_test VALUES (1); END",
        )
    } else {
        (
            "SELECT COUNT(*) FROM tenancy_identities",
            "CREATE TRIGGER reject_commit AFTER INSERT ON tenancy_identities BEGIN INSERT INTO commit_test VALUES (1); END",
        )
    };
    let metadata = TenantMetadata::default();
    let standalone = "standalone".parse()?;
    run_central(issuer.grant_central()?, async {
        registry.create(&standalone, &metadata).await?;
        assert!(registry.get(&standalone).await?.is_some());
        Ok::<_, laravel::Error>(())
    })
    .await??;

    let rejected = FixedId::new("rejected")?;
    let generated = FixedId::new("generated")?;
    let recorded = Arc::new(RecordEvents {
        probe: probe.clone(),
        count_query,
        deliveries: Mutex::default(),
    });
    let app = Application::configure()
        .replace_env(Env::default())
        .with_events({
            let recorded = recorded.clone();
            let rejected = rejected.id.clone();
            let generated = generated.id.clone();
            move |events, _| {
                let log = recorded.clone();
                events.listen(move |event: Event<SavingTenant>| {
                    let log = log.clone();
                    async move { log.record("saving", &event.tenant, event.revision).await }
                });
                let log = recorded.clone();
                events.listen(move |event: Event<CreatingTenant>| {
                    let (log, rejected) = (log.clone(), rejected.clone());
                    async move {
                        log.record("creating", &event.tenant, event.revision)
                            .await?;
                        if event.tenant == rejected {
                            return Err(RegistryError::DuplicateIdentity.into());
                        }
                        Ok(())
                    }
                });
                let log = recorded.clone();
                events.listen_at_dispatch(move |event: Event<TenantCreated>| {
                    let (log, generated) = (log.clone(), generated.clone());
                    async move {
                        log.record("created", &event.tenant, event.revision).await?;
                        if event.tenant == generated {
                            return Err(RegistryError::DuplicateIdentity.into());
                        }
                        Ok(())
                    }
                });
                events.listen(move |event: Event<TenantSaved>| {
                    let log = recorded.clone();
                    async move { log.record("saved", &event.tenant, event.revision).await }
                });
            }
        })
        .create();

    app.scope(async || {
        let explicit = "explicit".parse()?;
        assert!(registry.create(&explicit, &metadata).await.is_err());
        recorded.assert_deliveries(&explicit, &[]);
        run_central(issuer.grant_central()?, async {
            registry.create(&explicit, &metadata).await?;
            recorded.assert_deliveries(
                &explicit,
                &[("saving", 1), ("creating", 1), ("created", 2), ("saved", 2)],
            );

            let duplicate = registry.create(&explicit, &metadata).await.unwrap_err();
            assert_eq!(duplicate.downcast_ref(), Some(&RegistryError::DuplicateIdentity));
            let duplicate_before = if standalone_sqlite {
                &[("saving", 2), ("creating", 2)][..]
            } else {
                &[]
            };
            recorded.assert_deliveries(&explicit, duplicate_before);

            let rejection = registry.create_generated(&rejected, None, &metadata, 3).await.unwrap_err();
            assert_eq!(
                rejection.downcast_ref::<std::io::Error>().unwrap().to_string(),
                RegistryError::DuplicateIdentity.to_string()
            );
            assert_eq!(rejected.attempts.load(Ordering::Relaxed), 1);
            assert!(registry.get(&rejected.id).await?.is_none());
            recorded.assert_deliveries(&rejected.id, &[("saving", 2), ("creating", 2)]);

            let created = registry.create_generated(&generated, None, &metadata, 3).await?;
            assert_eq!(created.tenant_id(), &generated.id);
            assert_eq!(generated.attempts.load(Ordering::Relaxed), 1);
            assert!(registry.get(&generated.id).await?.is_some());
            recorded.assert_deliveries(
                &generated.id,
                &[("saving", 2), ("creating", 2), ("created", 3), ("saved", 3)],
            );

            // Fail COMMIT after INSERT and after-commit registration.
            probe.query("CREATE TABLE required_for_commit (id INTEGER PRIMARY KEY)").statement().await?;
            probe.query("CREATE TABLE commit_test (id INTEGER REFERENCES required_for_commit(id) DEFERRABLE INITIALLY DEFERRED)").statement().await?;
            probe.query(reject_commit_query).statement().await?;
            let rolled_back = "rolled-back".parse()?;
            let error = registry.create(&rolled_back, &metadata).await.unwrap_err();
            assert!(format!("{error:?}").contains("FOREIGN KEY constraint failed"), "{error:?}");
            recorded.assert_deliveries(&rolled_back, &[("saving", 3), ("creating", 3)]);
            assert_eq!(probe.query(count_query).scalar::<i64>().await?, Some(3));
            Ok::<_, laravel::Error>(())
        })
        .await?
    })
    .await
}
