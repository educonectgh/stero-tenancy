use super::*;
use laravel::{
    Application,
    config::{Env, queue::ConnectionConfig as QueueConnection},
    crypt::{Cipher, Encrypter},
    testing::{MakesConsoleRequests, MakesHttpRequests},
};
use rust_tenancy_lab::{
    current_tenant,
    identification::{Host, Mode, Policy, Route},
    queue::{IdQueue, JobScope, QueueKeys},
    require_central,
};
use std::{os::unix::fs::OpenOptionsExt, time::Duration};

struct Membership;
impl Policy for Membership {
    async fn tenant(&self, request: &laravel::http::Request, tenant: &TenantId) -> Result<bool> {
        require_central()?;
        Ok(request.header("x-synthetic-member") == Some(tenant.as_str()))
    }
    async fn central(&self, _: &laravel::http::Request) -> Result<bool> {
        Ok(true)
    }
}

async fn open() -> Result<(TenancyConfig, TenancyManager)> {
    let app = crate::configure().create();
    let config = app.config();
    let settings = config.section::<TenancyConfig>().clone();
    let registry = settings
        .open_registry(&config.database, &std::env::current_dir()?)
        .await?;
    Ok((settings, registry))
}

#[tokio::test]
async fn school_http_and_jobs() -> Result<()> {
    use crate::app::tenancy_config::setup;
    let (mut settings, manager) = open().await?;
    manager
        .central(async {
            let a = manager.registry().get(&id(A)).await?.unwrap();
            assert!(
                setup::bind_verified_domains(&manager, a.revision(), "www.central.test", &[])
                    .await
                    .is_err()
            );
            let updated = setup::bind_verified_domains(
                &manager,
                a.revision(),
                "first.test",
                &["a.central.test", "alpha.test"],
            )
            .await?;
            assert_eq!(
                setup::primary_host(&manager, updated.revision()).await?,
                "first.test"
            );
            assert!(setup::primary_host(&manager, a.revision()).await.is_err());
            let pool = NativePool::open(&manager, backend(&manager, &id(B))?)?;
            let row = manager.registry().get(&id(B)).await?.unwrap();
            pool.migrate(
                row.revision(),
                Uuid::from_u128(1002),
                &tenant_files().into(),
            )
            .await?;
            Ok(())
        })
        .await?;
    let db = DatabaseManager::new(&Database::default(), ".").connect(sqlite(file(B)))?;
    db.query("UPDATE records SET marker='B' WHERE id=1")
        .statement()
        .await?;
    db.close().await;
    let transport = root().join("queue.sqlite");
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&transport)?;
    let queue = setup::Queue {
        keys: QueueKeys::new(
            "fixture".into(),
            Encrypter::new([8; 32], Cipher::Aes256Gcm)?,
        )?,
        transport: &transport,
        register: |queue| {
            queue.register("report", JobScope::Tenant, |_| async {
                let tenant = current_tenant()?;
                let db = laravel::resolve::<ConfiguredTenantConnection>().await?;
                let marker = db.find::<Record>("records", 1).await?.unwrap().marker;
                std::fs::write(root().join(tenant.as_str()), marker)?;
                Ok(())
            })
        },
    };
    let disk = root().join("tenant-disk");
    std::fs::create_dir(&disk)?;
    let sessions = (
        Encrypter::new([7; 32], Cipher::Aes256Gcm)?,
        Duration::from_secs(300),
    );
    let provider = setup::services(
        &mut settings,
        manager.clone(),
        Some(&disk),
        Some(sessions),
        Some(queue),
    )
    .await?
    .fleet("schools", operations);
    let provider = setup::http(&mut settings, provider, &["/school"], || Membership)?;
    settings
        .identification
        .as_mut()
        .unwrap()
        .routes
        .push(Route::new("/office", Mode::Central, Host::Entry));
    let app = Application::configure()
        .replace_env(Env::default())
        .with_providers(move |p| {
            p.add(provider);
        })
        .with_config(move |c, _| {
            c.set(settings);
            c.database.default = "central".into();
            c.database
                .add_connection("central", sqlite(root().join("central.sqlite")));
            c.queue.default = "tenant".into();
            c.queue
                .add_connection("tenant", QueueConnection::custom("tenant").queue("tenant"));
        })
        .with_middleware(|m, _| {
            m.trust_hosts([
                "a.central.test",
                "first.test",
                "second.test",
                "central.test",
            ]);
        })
        .with_routing(|r, _| {
            r.routes(|router| {
                router.get("/school", || async {
                    use rust_tenancy_lab::resources::{Disk, Sessions, Store};
                    let cache = laravel::resolve::<Store>().await.unwrap().cache();
                    assert!(cache.get("same").await.unwrap().is_none());
                    cache
                        .put("same", "private", None, Duration::from_secs(60))
                        .await
                        .unwrap();
                    laravel::resolve::<Arc<Sessions>>().await.unwrap();
                    let disk = laravel::resolve::<Arc<Disk>>().await.unwrap();
                    assert!(disk.list().await.unwrap().is_empty());
                    disk.put("same", b"private".as_slice()).await.unwrap();
                    laravel::resolve::<Arc<IdQueue>>()
                        .await
                        .unwrap()
                        .dispatch_tenant("report", &[], Duration::from_secs(120))
                        .await
                        .unwrap();
                    "queued"
                });
                router.get("/office", || async {
                    require_central().unwrap();
                    "office"
                });
            });
        })
        .create();
    app.get("/school")
        .header("host", "first.test")
        .header("x-synthetic-member", B)
        .await
        .assert_not_found();
    for (host, value) in [("a.central.test", A), ("second.test", B)] {
        app.get("/school")
            .header("host", host)
            .header("x-synthetic-member", value)
            .await
            .assert_ok();
    }
    app.command("queue:work --stop-when-empty --sleep=0")
        .await
        .assert_successful();
    assert_eq!(std::fs::read_to_string(root().join(A))?, "school-a-only");
    assert_eq!(std::fs::read_to_string(root().join(B))?, "B");
    manager
        .central(async {
            let store = manager.registry();
            let row = store.get(&id(A)).await?.unwrap();
            store.set_maintenance(row.revision(), true).await?;
            Ok(())
        })
        .await?;
    app.get("/school")
        .header("host", "first.test")
        .header("x-synthetic-member", A)
        .await
        .assert_status(503);
    app.get("/office")
        .header("host", "central.test")
        .await
        .assert_ok();
    Ok(())
}

#[tokio::test]
async fn resume_school() -> Result<()> {
    let (_, manager) = open().await?;
    manager
        .central(async {
            let store = manager.registry();
            assert!(store.in_maintenance(&id(A)).await?);
            let row = store.get(&id(A)).await?.unwrap();
            store.set_maintenance(row.revision(), false).await?;
            Ok(())
        })
        .await
}
