use super::*;
use laravel::{
    Application,
    config::{Env, queue::ConnectionConfig as QueueConnection},
    crypt::{Cipher, Encrypter},
    testing::{MakesConsoleRequests, MakesHttpRequests},
};
use std::{os::unix::fs::OpenOptionsExt, time::Duration};
use stero_tenancy::{
    current_tenant,
    identification::{Host, Mode, Policy, Route},
    queue::{IdQueue, JobScope, QueueKeys},
    require_central,
};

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

#[tokio::test]
async fn generated_welcome() -> Result<()> {
    use crate::app::tenancy_provider::TenantServiceProvider;
    use laravel::axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;
    let app = crate::configure().create();
    let router = TenantServiceProvider::tenant_router(
        app.config(),
        vec!["first.test".into(), "central.test".into()],
        || Membership,
    )
    .await?;
    for (host, member, allowed) in [
        ("first.test", A, true),
        ("first.test", B, false),
        ("central.test", A, false),
    ] {
        let request = Request::builder()
            .uri("/")
            .header("host", host)
            .header("x-synthetic-member", member)
            .body(Body::empty())?;
        let response = router.clone().oneshot(request).await?;
        assert_eq!(response.status().is_success(), allowed, "{host}");
        let body = to_bytes(response.into_body(), 65536).await?;
        assert_eq!(body.as_ref() == b"Welcome to your tenant", allowed);
    }
    Ok(())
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
async fn installed_service_inputs() -> Result<()> {
    use stero_tenancy::resources::{Disk, Sessions, Store};
    let path = root().join("installed.sqlite");
    let app = crate::configure().create();
    app.boot().await?;
    app.scope(async || {
        assert!(laravel::resolve::<Arc<IdQueue>>().await.is_err());
        assert!(laravel::resolve::<Store>().await.is_ok());
        Ok::<_, laravel::Error>(())
    })
    .await?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let app = crate::configure().create();
    app.boot().await?;
    assert_eq!(path.metadata()?.len(), 0);
    assert!(!root().join("disk/.tenancy").exists());
    let cache = app.resolve::<Store>().await.cache();
    let disk = app.resolve::<Arc<Disk>>().await;
    let sessions = app.resolve::<Arc<Sessions>>().await;
    let queue = app.resolve::<Arc<IdQueue>>().await;
    assert!(cache.get("outside").await.is_err());
    assert!(disk.list().await.is_err());
    assert!(
        sessions
            .issue(stero_tenancy::resources::Identity::Local { user: 1 })
            .await
            .is_err()
    );
    assert!(
        queue
            .dispatch_tenant("installed", &[], Duration::from_secs(60))
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn school_http_and_jobs() -> Result<()> {
    use crate::app::tenancy_provider::setup;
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
    #[cfg(feature = "servers")]
    let [central, _, second] = servers::databases();
    #[cfg(not(feature = "servers"))]
    let (central, second) = (sqlite(root().join("central.sqlite")), sqlite(file(B)));
    let db = DatabaseManager::new(&Database::default(), ".").connect(second)?;
    db.query("UPDATE records SET marker='B' WHERE id=1")
        .statement()
        .await?;
    db.close().await;
    #[cfg(feature = "servers")]
    settings
        .reports
        .servers
        .push((B.into(), servers::second_report().await?));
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
    .await?;
    let provider = provider.installed_migrations("app", tenant_files().into());
    let provider = setup::http(&mut settings, provider, &["/school", "/stale"], || {
        Membership
    })?;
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
            #[cfg(feature = "servers")]
            servers::writer(&mut c.database, &mut settings);
            c.set(settings);
            c.database.default = "central".into();
            c.database.add_connection("central", central);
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
                    use stero_tenancy::resources::{Disk, Sessions, Store};
                    let cache = laravel::resolve::<Store>().await.unwrap().cache();
                    assert!(cache.get("same").await.unwrap().is_none());
                    cache
                        .put("same", "private", None, Duration::from_secs(60))
                        .await
                        .unwrap();
                    let sessions = laravel::resolve::<Arc<Sessions>>().await.unwrap();
                    let path = root().join("cookie-a");
                    if current_tenant().unwrap() == id(A) {
                        let cookie = sessions
                            .issue(stero_tenancy::resources::Identity::Local { user: 1 })
                            .await
                            .unwrap();
                        std::fs::write(path, cookie).unwrap();
                    } else {
                        assert!(
                            sessions
                                .end(&std::fs::read_to_string(path).unwrap())
                                .await
                                .is_err()
                        );
                    }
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
                router.get("/stale", || async {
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
    std::fs::remove_file(root().join(A))?;
    app.get("/stale")
        .header("host", "first.test")
        .header("x-synthetic-member", A)
        .await
        .assert_ok();
    manager
        .central(async {
            let store = manager.registry();
            let row = store.get(&id(A)).await?.unwrap();
            store.set_maintenance(row.revision(), true).await?;
            Ok(())
        })
        .await?;
    app.command("queue:work --stop-when-empty --sleep=0")
        .await
        .assert_successful();
    assert!(!root().join(A).exists());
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
