mod support;
use laravel::{
    Application,
    config::Env,
    http::Request,
    testing::{MakesConsoleRequests, MakesHttpRequests},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use stero_tenancy::{
    Authority, CentralGrant, ScopeError, TenantId, current_tenant, identification::*,
    lifecycle::Pipeline, provider::*, run_tenant,
};

struct Catalog;
impl Directory for Catalog {
    type Permit = ();
    async fn find(&self, hint: &Hint, _: &[&str]) -> Result<Vec<Observation>, Failure> {
        let Hint::Domain(host) = hint else {
            return Err(Failure::Rejected);
        };
        let id = match host.as_str() {
            "a.test" => "a",
            "b.test" => "b",
            _ => return Ok(vec![]),
        };
        Ok(vec![Observation {
            id: id.parse().unwrap(),
            revision: 1,
            related: Default::default(),
        }])
    }
    async fn admit(&self, hints: &[Hint], row: &Observation) -> Result<(), Failure> {
        if hints != [Hint::Domain(format!("{}.test", row.id.as_str()))] || row.revision != 1 {
            return Err(Failure::Rejected);
        }
        Ok(())
    }
}
impl Policy for Catalog {
    async fn tenant(&self, r: &Request, id: &TenantId) -> laravel::Result<bool> {
        Ok(r.header("x-fixture") == Some(id.as_str()))
    }
}

#[derive(Clone)]
struct Memory {
    issuer: Authority,
    steps: Arc<Mutex<Vec<Migration>>>,
    skip_write: bool,
}
impl CentralSchema for Memory {
    async fn authorize(&self) -> laravel::Result<CentralGrant> {
        Ok(self.issuer.grant_central()?)
    }
    async fn inspect(&self) -> laravel::Result<Layout> {
        self.issuer.verifier().require_central()?;
        Ok(self
            .steps
            .lock()
            .unwrap()
            .last()
            .map_or(Layout::Absent, |s| s.after()))
    }
    async fn apply(&self, step: Migration) -> laravel::Result<()> {
        self.issuer.verifier().require_central()?;
        let mut steps = self.steps.lock().unwrap();
        assert_eq!(
            step.before(),
            steps.last().map_or(Layout::Absent, |s| s.after())
        );
        if !self.skip_write {
            steps.push(step);
        }
        Ok(())
    }
}
fn memory(issuer: &Authority) -> Memory {
    Memory {
        issuer: issuer.clone(),
        steps: Default::default(),
        skip_write: false,
    }
}

fn console_app(provider: TenancyConsoleProvider) -> Application {
    Application::configure()
        .replace_env(Env::default())
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_routing(|routes, _| {
            routes.routes(|router| {
                router.get("/health", || async { "healthy" });
            });
        })
        .create()
}

#[tokio::test]
async fn console_provider_lists_enabled_commands_without_host_services() {
    let app = console_app(TenancyConsoleProvider::default());
    let list = app.command("list").await;
    list.assert_successful();
    let mut names: Vec<_> = list
        .output()
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| name.starts_with("tenancy:"))
        .collect();
    names.sort_unstable();
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    assert_eq!(
        names,
        [
            "tenancy:fleet",
            "tenancy:fresh",
            "tenancy:install",
            "tenancy:list",
            "tenancy:make-migration",
            "tenancy:migrate",
            "tenancy:run",
            "tenancy:seed",
        ]
    );
    #[cfg(not(any(feature = "sqlite", feature = "postgres", feature = "mysql")))]
    assert_eq!(names, ["tenancy:install"]);

    app.get("/health").await.assert_ok().assert_see("healthy");
    app.command("tenancy:install").await.assert_failed();
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    app.command("tenancy:fleet list --all")
        .await
        .assert_failed();
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    for command in [
        "tenancy:list --all",
        "tenancy:migrate --tenant a",
        "tenancy:fresh --tenant a --confirm",
        "tenancy:seed --tenant a",
    ] {
        app.command(command)
            .await
            .assert_failed()
            .assert_error_output_contains("Register .fleet");
    }
    #[cfg(feature = "sqlite")]
    app.command("tenancy:run --tenant a -- report")
        .await
        .assert_failed();
}

#[tokio::test]
async fn console_provider_only_migrates_on_explicit_install() {
    let issuer = Authority::new();
    let store = memory(&issuer);
    let app = console_app(
        TenancyConsoleProvider::default().with_schema(issuer.verifier(), store.clone()),
    );
    app.command("list").await.assert_successful();
    assert!(store.steps.lock().unwrap().is_empty());
    app.command("tenancy:install").await.assert_successful();
    assert_eq!(store.steps.lock().unwrap().len(), 2);
}

fn gateway(issuer: Authority) -> Gateway<Catalog, Catalog> {
    let pipeline = Pipeline::new(issuer.verifier(), vec![]).unwrap();
    let config = Config {
        routes: vec![Route::new("/show", Mode::Tenant, Host::Domain)],
        ..Default::default()
    };
    Gateway::new(issuer, Catalog, Catalog, config, pipeline).unwrap()
}

#[cfg(feature = "sqlite")]
mod tenant {
    include!("../templates/tenant.rs");
}
#[cfg(feature = "sqlite")]
mod domain {
    include!("../templates/domain.rs");
}

#[cfg(all(feature = "sqlite", unix))]
#[tokio::test]
async fn installed_queue_requires_its_own_connection_and_defers_trusted_inputs() {
    use laravel::config::queue::ConnectionConfig;
    let tenant = ConnectionConfig::custom("tenant").queue("tenant").into();
    for (selected, connection, allowed) in [
        (true, tenant, true),
        (true, ConnectionConfig::Sync, false),
        (false, ConnectionConfig::Sync, true),
    ] {
        let app = Application::configure()
            .replace_env(Env::default())
            .with_config(move |config, _| {
                let mut tenancy = TenancyConfig::text::<tenant::Tenant, domain::Domain>(
                    DatabaseAdapter::Sqlite,
                    tenant::Tenant::id_generation(),
                );
                if selected {
                    tenancy
                        .extensions
                        .push(Selection::new(Facility::Queue, "tenant"));
                }
                config.queue.add_connection("tenant", connection);
                config.set(tenancy);
            })
            .with_providers(|providers| {
                providers.add(
                    ConfiguredTenancyProvider::default()
                        .installed_services(|| panic!("boot must not read protected inputs")),
                );
            })
            .create();
        assert_eq!(app.boot().await.is_ok(), allowed);
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn explicit_console_cannot_shadow_configured_schema() {
    for console_first in [true, false] {
        for conflicting in [true, false] {
            let issuer = Authority::new();
            let primary = memory(&issuer);
            let other = memory(&issuer);
            let configured = ConfiguredTenancyProvider::default()
                .with_schema(issuer.verifier(), primary.clone());
            let mut console = TenancyConsoleProvider::default();
            if conflicting {
                console = console.with_schema(issuer.verifier(), other.clone());
            }
            let app = Application::configure()
                .replace_env(Env::default())
                .with_config(|config, _| {
                    config.set(TenancyConfig::text::<tenant::Tenant, domain::Domain>(
                        DatabaseAdapter::Sqlite,
                        tenant::Tenant::id_generation(),
                    ));
                })
                .with_providers(move |providers| {
                    if console_first {
                        providers.add(console).add(configured);
                    } else {
                        providers.add(configured).add(console);
                    }
                })
                .create();
            app.boot().await.unwrap();
            assert!(primary.steps.lock().unwrap().is_empty());
            let result = app.command("tenancy:install").await;
            if conflicting {
                result.assert_failed();
                assert!(
                    result
                        .error_output()
                        .contains("multiple central schema adapters")
                );
                assert!(primary.steps.lock().unwrap().is_empty());
            } else {
                result.assert_successful();
                assert_eq!(primary.steps.lock().unwrap().len(), 2);
            }
            assert!(other.steps.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn mixed_providers_only_install_with_one_schema() {
    for console_first in [true, false] {
        for console_configured in [true, false] {
            let http_issuer = Authority::new();
            let http_store = memory(&http_issuer);
            let console_issuer = Authority::new();
            let console_store = memory(&console_issuer);
            let http = TenancyProvider::new(gateway(http_issuer), http_store.clone());
            let mut console = TenancyConsoleProvider::default();
            if console_configured {
                console = console.with_schema(console_issuer.verifier(), console_store.clone());
            }
            let app = Application::configure()
                .replace_env(Env::default())
                .with_providers(move |providers| {
                    if console_first {
                        providers.add(console).add(http);
                    } else {
                        providers.add(http).add(console);
                    }
                })
                .create();

            let install = app.command("tenancy:install").await;
            if console_configured {
                install.assert_failed();
                assert!(http_store.steps.lock().unwrap().is_empty());
            } else {
                install.assert_successful();
                assert_eq!(http_store.steps.lock().unwrap().len(), 2);
            }
            assert!(console_store.steps.lock().unwrap().is_empty());
        }
    }
}

fn app(
    issuer: Authority,
    store: impl CentralSchema,
    count: Arc<AtomicUsize>,
    duplicate: bool,
) -> Application {
    let provider = TenancyProvider::new(gateway(issuer), store)
        .feature("metrics", true, move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .feature(
            if duplicate { "metrics" } else { "disabled" },
            false,
            |_| panic!("disabled feature"),
        );
    Application::configure()
        .replace_env(Env::default())
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_middleware(|mw, _| {
            mw.trust_hosts(["a.test", "b.test"]);
        })
        .with_routing(|r, _| {
            r.routes(|router| {
                router.get("/show", || async {
                    current_tenant().unwrap().as_str().to_owned()
                });
            });
        })
        .create()
}
#[tokio::test]
async fn feature_boot_is_once_per_app_and_validates_before_effects() {
    let count = Arc::new(AtomicUsize::new(0));
    for n in 1..=2 {
        let issuer = support::authority(&["a", "b"]);
        let store = memory(&issuer);
        let instance = app(issuer, store.clone(), count.clone(), false);
        instance.boot().await.unwrap();
        instance.boot().await.unwrap();
        for id in ["a", "b", "a"] {
            instance
                .get("/show")
                .header("host", format!("{id}.test"))
                .header("x-fixture", id)
                .await
                .assert_ok()
                .assert_see(id);
        }
        assert_eq!(count.load(Ordering::SeqCst), n);
        assert!(store.steps.lock().unwrap().is_empty());
    }
    let issuer = Authority::new();
    let bad = app(issuer.clone(), memory(&issuer), count.clone(), true);
    assert!(bad.boot().await.is_err());
    assert_eq!(count.load(Ordering::SeqCst), 2);
}
#[tokio::test]
async fn install_is_explicit_verified_and_idempotent() {
    let issuer = support::authority(&["a"]);
    let store = memory(&issuer);
    let instance = app(issuer.clone(), store.clone(), Default::default(), false);
    run_tenant(support::grant(&issuer, &"a".parse().unwrap()), async {
        instance.command("tenancy:install").await.assert_failed();
    })
    .await
    .unwrap();
    assert!(store.steps.lock().unwrap().is_empty());
    for _ in 0..2 {
        instance
            .command("tenancy:install")
            .await
            .assert_successful();
    }
    assert_eq!(
        *store.steps.lock().unwrap(),
        [
            Migration::CreateAttributes,
            Migration::AddCredentialReference
        ]
    );
    for invalid in [
        memory(&Authority::new()),
        Memory {
            skip_write: true,
            ..memory(&issuer)
        },
    ] {
        app(issuer.clone(), invalid.clone(), Default::default(), false)
            .command("tenancy:install")
            .await
            .assert_failed();
        assert!(invalid.steps.lock().unwrap().is_empty());
    }
    assert_eq!(current_tenant(), Err(ScopeError::Missing));
}

#[cfg(feature = "sqlite")]
mod native {
    use super::*;
    use laravel::{
        config::database::{ConnectionConfig, Database},
        db::{Connection, DatabaseManager},
    };
    use stero_tenancy::{
        run_central,
        secrets::{Field, Vault},
    };

    // Exclusive, synthetic, single-connection maintenance fixture.
    #[derive(Clone)]
    struct Store(Authority, Connection);
    impl CentralSchema for Store {
        async fn authorize(&self) -> laravel::Result<CentralGrant> {
            Ok(self.0.grant_central()?)
        }
        async fn inspect(&self) -> laravel::Result<Layout> {
            self.0.verifier().require_central()?;
            let name = "tenancy_fields";
            if !self.1.schema().has_table(name).await? {
                return Ok(Layout::Absent);
            }
            let columns = self.1.schema().columns(name).await?;
            let indexes = self.1.schema().indexes(name).await?;
            let names: Vec<_> = columns.iter().map(|col| col.name.as_str()).collect();
            if !indexes
                .iter()
                .any(|index| index.primary && index.columns == ["tenant_id"])
                || columns.iter().any(|c| {
                    if c.name == "tenant_id" {
                        c.nullable || !c.type_name.eq_ignore_ascii_case("blob")
                    } else {
                        !c.nullable || !c.type_name.eq_ignore_ascii_case("text")
                    }
                })
            {
                return Err(ScopeError::Conflict.into());
            }
            match names.as_slice() {
                ["tenant_id", "attributes"] => Ok(Layout::AttributesV1),
                ["tenant_id", "attributes", "credential_ref"] => Ok(Layout::CurrentV2),
                _ => Err(ScopeError::Conflict.into()),
            }
        }
        async fn apply(&self, step: Migration) -> laravel::Result<()> {
            if self.inspect().await? != step.before() {
                return Err(ScopeError::Conflict.into());
            }
            step.execute(&self.0.verifier(), self.1.schema()).await
        }
    }

    #[tokio::test]
    async fn real_central_ddl_preserves_envelopes_and_never_touches_tenant() -> laravel::Result<()>
    {
        let issuer = support::authority(&["a"]);
        let manager = DatabaseManager::new(&Database::default(), ".");
        for name in ["central", "tenant", "fresh"] {
            manager.add_connection(name, ConnectionConfig::new("sqlite::memory:"));
        }
        let db = manager.connection("central")?;
        let tenant = manager.connection("tenant")?;
        let store = Store(issuer.clone(), db.clone());
        let id: TenantId = "a".parse()?;
        let vault = Vault::new(issuer.verifier(), &[7; 32], None)?;
        let private = "synthetic-field";
        let instance = app(issuer.clone(), store.clone(), Default::default(), false);
        instance.boot().await?;
        assert!(!db.schema().has_table("tenancy_fields").await?);
        run_central(issuer.grant_central()?, async {
            store.apply(Migration::CreateAttributes).await?;
            assert_eq!(store.inspect().await?, Layout::AttributesV1);
            let envelope = vault.seal(&id, Field::Attributes, private)?;
            db.query("INSERT INTO tenancy_fields (tenant_id, attributes) VALUES (?, ?)")
                .bind(id.canonical_bytes())
                .bind(envelope)
                .insert()
                .await?;
            Ok::<_, laravel::Error>(())
        })
        .await??;
        let fresh = app(
            issuer.clone(),
            Store(issuer.clone(), manager.connection("fresh")?),
            Default::default(),
            false,
        );
        for application in [&instance, &fresh] {
            for _ in 0..2 {
                application
                    .command("tenancy:install")
                    .await
                    .assert_successful();
            }
        }
        run_central(issuer.grant_central()?,async{
            assert_eq!(store.inspect().await?,Layout::CurrentV2);
            let data=db.query("SELECT attributes FROM tenancy_fields WHERE tenant_id = ? AND credential_ref IS NULL").bind(id.canonical_bytes()).scalar::<String>().await?.unwrap();
            assert!(!data.contains(private));
            assert_eq!(vault.open(&id,Field::Attributes,&data)?.expose(),private);
            Ok::<_,laravel::Error>(())
        }).await??;
        assert!(!tenant.schema().has_table("tenancy_fields").await?);
        db.query("ALTER TABLE tenancy_fields ADD COLUMN unexpected TEXT")
            .statement()
            .await?;
        instance.command("tenancy:install").await.assert_failed();
        Ok(())
    }
}
