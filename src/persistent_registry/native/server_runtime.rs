//! Additional acceptance for the native admission fixture without SQLite.
use super::*;
use crate::{
    ConfiguredTenancyProvider, ScopeError, TenancyManager, current_tenant,
    durable::run_durable_tenant,
    http::{ResolveDurableTenant, TenantAuthorizer},
    lifecycle::Pipeline,
    provider::{Facility, Selection},
    queue::{CleanWorker, IdQueue, QueueKeys},
    resources::{
        CsrfToken, Disk, Identity, Membership, SessionControl, SessionUser, Sessions, Store,
        TenantSessionGuard,
    },
};
use laravel::{
    Application, Result,
    config::{Env, database::Source},
    container::Inject,
    crypt::{Cipher, Encrypter},
    http::{Request, UploadedFile, client::Attachment},
    queue::{self, Attempt, Queueable, callback, job},
    testing::{MakesConsoleRequests, MakesHttpRequests},
    validation::{Valid, Validate},
};
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

mod broker {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/test_transport.rs"
    ));
}

pub(super) fn adapter(config: &ConnectionConfig) -> Result<DatabaseAdapter> {
    Ok(match &config.source {
        #[cfg(feature = "postgres")]
        Source::Postgres(_) => DatabaseAdapter::Postgres,
        #[cfg(feature = "mysql")]
        Source::MySql(_) => DatabaseAdapter::MySql,
        #[cfg(feature = "mysql")]
        Source::MariaDb(_) => DatabaseAdapter::MariaDb,
        _ => return Err(ScopeError::Conflict.into()),
    })
}

// Check the live server before migrating anything, including in child processes.
pub(super) async fn check_driver(config: &ConnectionConfig, driver: Driver) -> Result<()> {
    let engine = std::env::var("TENANCY_TEST_TENANT_DRIVER")?;
    assert_eq!(adapter(config)?.driver(), driver);
    let db =
        laravel::db::DatabaseManager::new(&Database::default(), ".").connect(config.clone())?;
    let version = db
        .query("SELECT VERSION()")
        .scalar::<String>()
        .await?
        .unwrap();
    match engine.as_str() {
        "postgres" => {
            assert_eq!(driver, Driver::Postgres);
            assert!(version.starts_with("PostgreSQL "));
        }
        "mysql" => {
            assert_eq!(driver, Driver::MySql);
            assert!(!version.contains("MariaDB"));
            let product = db
                .query("SELECT @@version_comment")
                .scalar::<String>()
                .await?
                .unwrap();
            assert!(product.contains("MySQL"));
        }
        "mariadb" => {
            assert_eq!(driver, Driver::MariaDb);
            assert!(version.contains("MariaDB"));
        }
        _ => panic!("unexpected server fixture"),
    }
    db.close().await;
    Ok(())
}

fn dedicated(config: &ConnectionConfig, name: &str) -> Result<ConnectionConfig> {
    Ok(match &config.source {
        #[cfg(feature = "postgres")]
        Source::Postgres(o) => ConnectionConfig::postgres(
            o.clone()
                .database(name)
                .username(name)
                .password("lab_service"),
        ),
        #[cfg(feature = "mysql")]
        Source::MySql(o) => ConnectionConfig::mysql(
            o.clone()
                .database(name)
                .username(name)
                .password("lab_service"),
        ),
        #[cfg(feature = "mysql")]
        Source::MariaDb(o) => ConnectionConfig::mariadb(
            o.clone()
                .database(name)
                .username(name)
                .password("lab_service"),
        ),
        _ => return Err(ScopeError::Conflict.into()),
    })
}

pub(super) fn connections(
    config: &ConnectionConfig,
    settings: &mut TenancyConfig,
) -> Result<ConnectionConfig> {
    settings
        .reports
        .servers
        .push(("77".into(), dedicated(config, "lab_report")?));
    dedicated(config, "lab_worker")
}

// Run the same guarded ID workload and V5 replay transactions with a synthetic
// broker. Laravel's actual database queue is tested independently below.
pub(super) async fn guarded(
    admission: &TenancyManager,
    provider: ConfiguredTenancyProvider,
    keys: QueueKeys,
    pipeline: impl FnOnce(&crate::AuthorityVerifier) -> Result<Pipeline>,
    configure: impl FnOnce(&mut IdQueue) -> Result<()>,
) -> Result<(ConfiguredTenancyProvider, impl Fn() -> usize)> {
    let service = admission
        .central(async {
            let mut q = IdQueue::new(admission.runtime(), keys, "proof".into(), "proof".into())?;
            q.bootstrap(pipeline(&admission.issuer().verifier())?)?;
            configure(&mut q)?;
            Ok(Arc::new(q))
        })
        .await?;
    let transport = Arc::new(broker::Transport::default());
    let probe = transport.clone();
    let provider = provider.extension(Facility::Queue, "proof", move |app, _| {
        app.instance(service.clone());
        let service = service.clone();
        let transport = transport.clone();
        app.queue().extend("proof", move |_, _| {
            let driver = service.guard(broker::TestDriver {
                transport: transport.clone(),
                allowed_job: None,
            });
            async move { Ok(driver) }
        });
        Ok(())
    });
    Ok((provider, move || probe.pending.lock().unwrap().len()))
}

struct Access;
impl TenantAuthorizer for Access {
    async fn allows(&self, r: &Request, tenant: &TenantId) -> Result<bool> {
        crate::require_central()?;
        Ok(matches!(tenant.as_str(), "77" | "78") && r.header("x-operator") == Some("member"))
    }
}
impl Membership for Access {
    async fn allows(&self, r: &Request, tenant: &TenantId, user: &Identity) -> Result<bool> {
        Ok(current_tenant()? == *tenant
            && matches!(user, Identity::Local { user: 7 })
            && r.header("x-revoked").is_none())
    }
}

#[derive(serde::Deserialize, Validate)]
#[validate(anyone)]
struct Upload {
    #[validate(required, max_kilobytes(1))]
    file: UploadedFile,
}

pub(super) async fn http(manager: &TenancyManager, store: &Store, one: &TenantId) -> Result<()> {
    let two: TenantId = "78".parse()?;
    let root = tempfile::tempdir()?;
    let (sessions, disk) = manager
        .central(async {
            manager
                .registry()
                .create(&two, &TenantMetadata::default())
                .await?;
            manager.refresh(&two).await?;
            Ok((
                Arc::new(Sessions::new(
                    store.clone(),
                    Encrypter::new([32; 32], Cipher::Aes256Gcm)?,
                    "__Host-school",
                    "web",
                    None,
                    Duration::from_secs(300),
                )?),
                Arc::new(Disk::bound_new(
                    manager.runtime().registry().clone(),
                    root.path(),
                    "private",
                    "school",
                )?),
            ))
        })
        .await?;
    let guard = sessions.request_guard();
    let middleware = sessions.clone().middleware(Access).protect_against_csrf();
    let admission = ResolveDurableTenant::new(manager.runtime(), Access);
    let calls = Arc::new(AtomicUsize::new(0));
    let reads = calls.clone();
    let writes = calls.clone();
    let writer = disk.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_services(move |s| {
            s.instance(guard);
        })
        .with_routing(move |r, _| {
            r.routes(move |router| {
                router
                    .prefix("/school/{tenant}")
                    .middleware(admission)
                    .middleware(middleware)
                    .middleware(laravel::auth::Authenticate::via::<TenantSessionGuard>())
                    .group(|router| {
                        router.get("/account", move |request: Request| {
                            let calls = reads.clone();
                            async move {
                                calls.fetch_add(1, Ordering::SeqCst);
                                let user = request.user::<SessionUser>().await?.unwrap();
                                assert_eq!(user.tenant(), &current_tenant()?);
                                assert!(matches!(user.identity(), Identity::Local { user: 7 }));
                                if request.header("x-logout").is_some() {
                                    request.extension::<SessionControl>().unwrap().logout();
                                }
                                let csrf = request.extension::<CsrfToken>().unwrap().as_str();
                                Ok::<_, laravel::Error>(
                                    serde_json::json!({"csrf":csrf}).to_string(),
                                )
                            }
                        });
                        router.post("/upload", move |Valid(form): Valid<Upload>| {
                            let disk = writer.clone();
                            let calls = writes.clone();
                            async move {
                                calls.fetch_add(1, Ordering::SeqCst);
                                assert!(disk.put_file_as("../bad", &form.file, 12).await.is_err());
                                disk.put_file_as("safe.txt", &form.file, 12).await?;
                                Ok::<_, laravel::Error>("stored")
                            }
                        });
                    });
            });
        })
        .create();
    let grant = async |id: &TenantId| {
        manager
            .central(async { Ok(manager.authorize(manager.observe(id).await?)?) })
            .await
    };
    for (index, id) in [one, &two].into_iter().enumerate() {
        let token = run_durable_tenant(
            grant(id).await?,
            sessions.issue(Identity::Local { user: 7 }),
        )
        .await?;
        let cookie = format!("__Host-school={token}");
        let page = format!("/school/{}/account", id.as_str());
        let get = |path: &str, value: &str| {
            app.get(path)
                .header("cookie", value)
                .header("x-operator", "member")
        };
        app.get(page.clone())
            .header("cookie", &cookie)
            .await
            .assert_not_found();
        get(
            if id == one {
                "/school/78/account"
            } else {
                "/school/77/account"
            },
            &cookie,
        )
        .await
        .assert_status(401);
        // Membership revocation consumes the session. Keep the live cookie
        // for the rotation, upload and logout sequence.
        let revoked = run_durable_tenant(
            grant(id).await?,
            sessions.issue(Identity::Local { user: 7 }),
        )
        .await?;
        let revoked = format!("__Host-school={revoked}");
        get(&page, &revoked)
            .header("x-revoked", "yes")
            .await
            .assert_status(401);
        get(&page, &revoked).await.assert_status(401);
        assert_eq!(calls.load(Ordering::SeqCst), 3 * index);
        let response = get(&page, &cookie).await;
        response.assert_ok();
        get(&page, &cookie).await.assert_status(401);
        let rotated = response
            .header("set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let upload = || {
            app.post(format!("/school/{}/upload", id.as_str()))
                .header("cookie", rotated)
                .header("x-operator", "member")
                .attach(
                    "file",
                    Attachment::from_data(id.as_str().as_bytes().to_vec(), "client.txt"),
                )
        };
        upload().await.assert_status(403);
        assert_eq!(calls.load(Ordering::SeqCst), 3 * index + 1);
        let sent = upload()
            .header("x-csrf-token", response.json()["csrf"].as_str().unwrap())
            .await;
        sent.assert_ok();
        let fresh = sent
            .header("set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        get(&page, fresh)
            .header("x-logout", "yes")
            .await
            .assert_ok();
        get(&page, fresh).await.assert_status(401);
        assert_eq!(calls.load(Ordering::SeqCst), 3 * index + 3);
    }
    assert!(disk.list().await.is_err());
    for id in [one, &two] {
        run_durable_tenant(grant(id).await?, async {
            assert_eq!(disk.list().await?, ["safe.txt"]);
            assert!(disk.get_with_limit("safe.txt", 1).await.is_err());
            assert_eq!(
                disk.get_with_limit("safe.txt", 12).await?.as_ref(),
                id.as_str().as_bytes()
            );
            Ok(())
        })
        .await?;
    }
    Ok(())
}

struct JobPolicy {
    manager: TenancyManager,
    owner: RegistryRevision,
    key: Encrypter,
    attempts: AtomicUsize,
    denied: AtomicUsize,
}
impl JobPolicy {
    async fn admit(&self, token: &str, action: &str) -> Result<()> {
        assert_eq!(current_tenant(), Err(ScopeError::Missing));
        let (id, revision, operation): (String, i64, String) = self.key.decrypt(token)?;
        let grant = self
            .manager
            .central(async {
                let candidate = self.manager.observe(&id.parse()?).await?;
                if candidate.revision() != &self.owner
                    || revision != self.owner.number()
                    || operation != action
                {
                    return Err(ScopeError::Conflict.into());
                }
                Ok(self.manager.authorize(candidate)?)
            })
            .await?;
        run_durable_tenant(grant, async {
            assert_eq!(&current_tenant()?, self.owner.tenant_id());
            self.attempts.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await
    }
}
#[derive(Queueable)]
struct ReportJob {
    token: String,
}
#[job(tries = 2)]
impl ReportJob {
    fn middleware(&self) -> CleanWorker {
        CleanWorker
    }
    async fn handle(self, attempt: &Attempt, policy: Inject<Arc<JobPolicy>>) -> Result<()> {
        policy.admit(&self.token, "report").await?;
        assert_eq!(current_tenant(), Err(ScopeError::Missing));
        if attempt.number() == 1 {
            return Err(std::io::Error::other("retry report").into());
        }
        Ok(())
    }
}
#[derive(Queueable)]
struct Completion {
    token: String,
}
#[callback]
impl Completion {
    async fn then(self, policy: Inject<Arc<JobPolicy>>) {
        let error = policy.admit(&self.token, "complete").await.unwrap_err();
        assert_eq!(
            error.downcast_ref::<ScopeError>(),
            Some(&ScopeError::Conflict)
        );
        policy.denied.fetch_add(1, Ordering::SeqCst);
    }
}

pub(super) async fn native_jobs(
    manager: &TenancyManager,
    owner: &RegistryRevision,
    config: &ConnectionConfig,
) -> Result<()> {
    let mut settings = TenancyConfig::new(TenancyProfile::new::<FixtureModel, FixtureModel>(
        adapter(config)?,
        TenantKeyKind::Text,
        IdGeneration::ModelAssigned,
    ));
    settings
        .extensions
        .push(Selection::new(Facility::Queue, "tenant"));
    let provider =
        ConfiguredTenancyProvider::default().installed_services(|| Ok(Default::default()));
    let unsupported = Application::configure()
        .replace_env(Env::default())
        .with_providers(move |p| {
            p.add(provider);
        })
        .with_config(move |c, _| {
            c.queue.add_connection(
                "tenant",
                laravel::config::queue::ConnectionConfig::custom("tenant").queue("tenant"),
            );
            c.set(settings);
        })
        .try_create();
    // Laravel validates the named driver before the provider's boot hook.
    let Err(laravel::foundation::StartupError::Queue(reason)) = unsupported else {
        panic!("expected Laravel to reject the unregistered SQLite transport");
    };
    assert!(reason.contains("driver `tenant`, which isn't registered"));

    let worker = dedicated(config, "lab_worker")?;
    let policy = Arc::new(JobPolicy {
        manager: manager.clone(),
        owner: owner.clone(),
        key: Encrypter::new([41; 32], Cipher::Aes256Gcm)?,
        attempts: AtomicUsize::new(0),
        denied: AtomicUsize::new(0),
    });
    let probe = policy.clone();
    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(move |c, _| {
            c.database.default = "worker".into();
            c.database.connections.insert("worker".into(), worker);
            c.queue.default = "database".into();
        })
        .with_services(move |s| {
            s.instance(probe);
        })
        .create();
    let token = policy
        .key
        .encrypt((owner.tenant_id().as_str(), owner.number(), "report"))?;
    app.scope(async || {
        queue::batch([ReportJob {
            token: token.clone(),
        }])
        .then(Completion { token })
        .await?;
        assert_eq!(
            laravel::db::default_connection()?
                .query("SELECT COUNT(*) FROM jobs")
                .scalar::<i64>()
                .await?,
            Some(1)
        );
        Ok::<_, laravel::Error>(())
    })
    .await?;
    app.command("queue:work --stop-when-empty --sleep=0")
        .await
        .assert_successful();
    app.scope(async || {
        for query in [
            "SELECT COUNT(*) FROM jobs",
            "SELECT COUNT(*) FROM failed_jobs",
        ] {
            assert_eq!(
                laravel::db::default_connection()?
                    .query(query)
                    .scalar::<i64>()
                    .await?,
                Some(0)
            );
        }
        Ok::<_, laravel::Error>(())
    })
    .await?;
    assert_eq!(policy.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(policy.denied.load(Ordering::SeqCst), 1);
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
    Ok(())
}
