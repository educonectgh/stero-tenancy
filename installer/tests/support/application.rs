use super::*;
use laravel::{
    Application,
    config::{Env, queue::ConnectionConfig as QueueConnection},
    crypt::{Cipher, Encrypter},
    testing::{MakesConsoleRequests, MakesHttpRequests},
};
use rust_tenancy_lab::{
    ConfiguredTenancyProvider, current_tenant,
    identification::{Config as Identification, Host, Mode, Policy, Route},
    lifecycle::Pipeline,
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
    let (mut settings, manager) = open().await?;
    manager
        .central(async {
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
    settings.identification = Some(Identification {
        central: vec!["central.test".into()],
        routes: vec![
            Route::new("/school", Mode::Tenant, Host::Domain),
            Route::new("/office", Mode::Central, Host::Entry),
        ],
        ..Default::default()
    });
    settings
        .extensions
        .push(Selection::new(Facility::Queue, "schools"));
    let provider = ConfiguredTenancyProvider::from_registry(manager.clone())
        .fleet("schools", operations)
        .ingress(|| Membership, |v| Pipeline::new(v.clone(), vec![]))
        .queue(
            "schools",
            "schools",
            QueueKeys::new(
                "fixture".into(),
                Encrypter::new([8; 32], Cipher::Aes256Gcm)?,
            )?,
            &transport,
            |v| Pipeline::new(v.clone(), vec![]),
            |queue| {
                queue.register("report", JobScope::Tenant, |_| async {
                    let tenant = current_tenant()?;
                    let db = laravel::resolve::<ConfiguredTenantConnection>().await?;
                    let marker = db.find::<Record>("records", 1).await?.unwrap().marker;
                    std::fs::write(root().join(tenant.as_str()), marker)?;
                    Ok(())
                })
            },
        )
        .await?;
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
            c.queue.default = "schools".into();
            c.queue.add_connection(
                "schools",
                QueueConnection::custom("schools").queue("schools"),
            );
        })
        .with_middleware(|m, _| {
            m.trust_hosts(["first.test", "second.test", "central.test"]);
        })
        .with_routing(|r, _| {
            r.routes(|router| {
                router.get("/school", || async {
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
    for (host, value) in [("first.test", A), ("second.test", B)] {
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
