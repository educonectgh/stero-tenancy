//! Isolated Laravel applications for tests. Enable the testing feature in dev-dependencies.
use crate::{
    Authority, ScopeError, TenantId, TenantSnapshot,
    database::maintenance::{Operation, TenantMigrations},
    run_central, run_tenant,
};
use laravel::{
    Application, Result,
    auth::Authenticatable,
    config::{
        Env,
        database::{ConnectionConfig, Database, SqliteOptions},
    },
    crypt::{Cipher, Encrypter},
    db::{DatabaseManager, Migrations},
    foundation::ApplicationBuilder,
    testing::{MakesHttpRequests, TestResponse},
};
use laravel_migrations::db::migrations::Migrator;
use std::{
    collections::HashMap,
    ops::Deref,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

type Configure = Arc<dyn Fn() -> ApplicationBuilder + Send + Sync>;

mod refresh;
pub use refresh::RefreshTenancy;
pub use stero_tenancy_test_macros::tenant_test;
pub type TestApp = TenancyTest;

/// A disposable test world. Only explicitly supplied migrations run. The builder
/// should register test-safe providers and routes without reading external secrets.
pub struct TenancyTest {
    pool: Option<Arc<refresh::Pool>>,
    configure: Configure,
    central_files: Migrations,
    tenant_files: Migrations,
    authority: Authority,
    central: Application,
    tenants: Mutex<HashMap<TenantId, Application>>,
    next: AtomicUsize,
}

impl TenancyTest {
    /// Build the central application. Use Default::default() for an empty migration set.
    pub async fn new(
        configure: impl Fn() -> ApplicationBuilder + Send + Sync + 'static,
        central: Migrations,
        tenants: Migrations,
    ) -> Result<Self> {
        TenantMigrations::Laravel(tenants.clone()).validate(Operation::Migrate, false)?;
        central.validate().map_err(std::io::Error::other)?;
        Self::build(Arc::new(configure), central, tenants, None).await
    }

    async fn build(
        configure: Configure,
        central_files: Migrations,
        tenant_files: Migrations,
        pool: Option<Arc<refresh::Pool>>,
    ) -> Result<Self> {
        let authority = Authority::new();
        let verifier = authority.verifier();
        let central = run_central(
            authority.grant_central()?,
            application(
                &configure,
                "central",
                &central_files,
                pool.as_ref().map(|p| (p.clone(), p.central())),
                move || verifier.require_central(),
            ),
        )
        .await??;
        Ok(Self {
            pool,
            configure,
            central_files,
            tenant_files,
            authority,
            central,
            tenants: Mutex::default(),
            next: AtomicUsize::new(1),
        })
    }

    /// Replace all databases and invalidate handles from before the refresh.
    pub async fn refresh(&mut self) -> Result<()> {
        *self = Self::build(
            self.configure.clone(),
            self.central_files.clone(),
            self.tenant_files.clone(),
            self.pool.clone(),
        )
        .await?;
        Ok(())
    }

    /// Create a fresh tenant with a generated string key.
    pub async fn create_tenant(&self) -> Result<TestTenant<'_>> {
        loop {
            let index = self.next.fetch_add(1, Ordering::Relaxed);
            let id = format!("tenant-{index}").parse::<TenantId>()?;
            match self.authority.activate(&id) {
                Err(ScopeError::Conflict) => continue,
                result => result?,
            }
            return self.provision(id).await;
        }
    }

    /// Use the ID of a model created by an application factory, or a fixture ID.
    pub async fn create_tenant_as(&self, id: TenantId) -> Result<TestTenant<'_>> {
        self.authority.activate(&id)?;
        self.provision(id).await
    }

    async fn provision(&self, id: TenantId) -> Result<TestTenant<'_>> {
        // A cancelled or failed migration must leave the ID available for retry.
        let mut pending = Pending {
            authority: &self.authority,
            id: Some(id.clone()),
        };
        let owner = self.authority.verifier().snapshot_tenant(&id)?;
        let guard = owner.clone();
        let app = run_tenant(
            self.authority.grant_tenant(owner.clone())?,
            application(
                &self.configure,
                "tenant",
                &self.tenant_files,
                self.pool
                    .as_ref()
                    .map(|p| p.tenant(&id).map(|path| (p.clone(), path)))
                    .transpose()?,
                move || guard.require_current(),
            ),
        )
        .await??;
        self.tenants
            .lock()
            .map_err(|_| ScopeError::Unavailable)?
            .insert(id, app);
        pending.id = None;
        Ok(TestTenant { world: self, owner })
    }

    /// Look up an existing fixture. Unknown IDs never create a database.
    pub fn tenant(&self, id: &TenantId) -> Result<TestTenant<'_>> {
        let tenants = self.tenants.lock().map_err(|_| ScopeError::Unavailable)?;
        if !tenants.contains_key(id) {
            return Err(ScopeError::Missing.into());
        }
        Ok(TestTenant {
            world: self,
            owner: self.authority.verifier().snapshot_tenant(id)?,
        })
    }

    /// Authenticate the original factory model, even when targeting another school.
    pub fn acting_as<'a, U: Authenticatable>(
        &'a self,
        actor: &'a TenantModel<U>,
    ) -> ActingAs<'a, U> {
        ActingAs { world: self, actor }
    }

    /// Transfer the fixture's private issuer into the identification middleware.
    /// Collect tenant routers first, then install this before tenant dispatch.
    pub fn into_ingress<D: crate::identification::Directory, P: crate::identification::Policy>(
        self,
        directory: D,
        policy: P,
        config: crate::identification::Config,
    ) -> Result<crate::identification::Ingress<D, P>> {
        let pipeline = crate::lifecycle::Pipeline::new(self.authority.verifier(), vec![])?;
        let gateway = crate::identification::Gateway::new(
            self.authority,
            directory,
            policy,
            config,
            pipeline,
        )?;
        Ok(crate::identification::Ingress(Arc::new(gateway)))
    }

    /// Run factories, requests and assertions inside the central Laravel app.
    pub async fn central<T>(&self, work: impl AsyncFnOnce(&Application) -> Result<T>) -> Result<T> {
        run_central(
            self.authority.grant_central()?,
            self.central.scope(async || work(&self.central).await),
        )
        .await?
    }

    /// Run application code in the tenant's Laravel context and restore the caller on exit.
    pub async fn as_tenant<T>(
        &self,
        tenant: &TenantSnapshot,
        work: impl AsyncFnOnce(&Application) -> Result<T>,
    ) -> Result<T> {
        let grant = self.authority.grant_tenant(tenant.clone())?;
        let app = self
            .tenants
            .lock()
            .map_err(|_| ScopeError::Unavailable)?
            .get(tenant.tenant_id())
            .cloned()
            .ok_or(ScopeError::Missing)?;
        run_tenant(grant, app.scope(async || work(&app).await)).await?
    }
}

/// A tenant in this fixture. Dereferences to its scope snapshot.
#[derive(Clone)]
pub struct TestTenant<'a> {
    world: &'a TenancyTest,
    owner: TenantSnapshot,
}

impl Deref for TestTenant<'_> {
    type Target = TenantSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.owner
    }
}

impl TestTenant<'_> {
    /// Keep a scope snapshot independently of the borrowed fixture.
    pub fn snapshot(&self) -> TenantSnapshot {
        self.owner.clone()
    }

    /// Run the model's registered Laravel factory inside this tenant.
    pub fn factory<M: TenantFactory>(&self) -> Factory<'_, M> {
        Factory {
            tenant: self,
            model: std::marker::PhantomData,
        }
    }
}

/// Laravel's factory macro generates inherent methods. Register these once
/// beside the model definitions with `tenant_factories!(User, Student)`.
pub trait TenantFactory: Sized {
    fn create_fixture() -> impl Future<Output = Result<Self>>;
}

/// Bridge Laravel's generated model factories to the typed tenant builder.
#[macro_export]
macro_rules! tenant_factories {
    ($($model:ty),+ $(,)?) => {$(
        impl $crate::testing::TenantFactory for $model {
            async fn create_fixture() -> ::laravel::Result<Self> {
                <$model>::factory().create().await
            }
        }
    )+};
}

/// A Laravel factory bound to one test tenant.
pub struct Factory<'a, M> {
    tenant: &'a TestTenant<'a>,
    model: std::marker::PhantomData<M>,
}

impl<M: TenantFactory> Factory<'_, M> {
    /// Persist a model in the tenant database and retain its origin.
    pub async fn create(self) -> Result<TenantModel<M>> {
        let owner = self.tenant.owner.clone();
        let model = self
            .tenant
            .world
            .as_tenant(&owner, async |_| M::create_fixture().await)
            .await?;
        Ok(TenantModel { owner, model })
    }
}

/// The original model with its issuing fixture and generation.
pub struct TenantModel<M> {
    owner: TenantSnapshot,
    model: M,
}

impl<M> Deref for TenantModel<M> {
    type Target = M;
    fn deref(&self) -> &M {
        &self.model
    }
}

/// A test identity waiting for a destination.
pub struct ActingAs<'a, U> {
    world: &'a TenancyTest,
    actor: &'a TenantModel<U>,
}

impl<'a, U: Authenticatable> ActingAs<'a, U> {
    /// Select the request's application without changing the authenticated user.
    pub fn on_tenant(self, target: &'a TenantSnapshot) -> TenantRequest<'a, U> {
        TenantRequest { auth: self, target }
    }
}

/// A request to the destination application as the original user.
pub struct TenantRequest<'a, U> {
    auth: ActingAs<'a, U>,
    target: &'a TenantSnapshot,
}

impl<U: Authenticatable> TenantRequest<'_, U> {
    /// Dispatch through Laravel. Only the application can return an HTTP denial.
    pub async fn try_get(self, uri: &str) -> Result<TestResponse> {
        let ActingAs { world, actor } = self.auth;
        world.authority.grant_tenant(actor.owner.clone())?;
        world
            .as_tenant(self.target, async |app| {
                Ok(app.get(uri).acting_as(&actor.model).await)
            })
            .await
    }

    /// Like Laravel's test client, fail the test on fixture errors.
    pub async fn get(self, uri: &str) -> TestResponse {
        self.try_get(uri)
            .await
            .expect("invalid tenant test request")
    }
}

struct Pending<'a> {
    authority: &'a Authority,
    id: Option<TenantId>,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if let Some(id) = &self.id {
            let _ = self.authority.retire(id);
        }
    }
}

async fn application(
    configure: &Configure,
    name: &'static str,
    files: &Migrations,
    slot: Option<(Arc<refresh::Pool>, std::path::PathBuf)>,
    check: impl Fn() -> std::result::Result<(), ScopeError> + Clone + Send + Sync + 'static,
) -> Result<Application> {
    // Laravel's for_testing reads .env. Replace the entire environment and
    // connection map, including any connections added by host configuration.
    let (pool, slot) = slot.unzip();
    let pooled = pool.is_some();
    let app = configure()
        .replace_env(Env::from_iter([
            ("APP_ENV", "testing"),
            ("CACHE_STORE", "memory"),
            ("SESSION_DRIVER", "memory"),
            ("QUEUE_CONNECTION", "sync"),
            ("MAIL_MAILER", "log"),
            ("BCRYPT_ROUNDS", "4"),
            ("OTEL_SDK_DISABLED", "true"),
            ("FEATURE_STORE", "memory"),
            ("WORKFLOW_STORE", "memory"),
            ("BROADCAST_CONNECTION", "discard"),
        ]))
        .with_env("APP_KEY", Encrypter::generate_key(Cipher::Aes256Cbc))
        .with_config(move |config, _| {
            let options = match slot {
                Some(path) => {
                    // Laravel also looks for on-disk schema dumps under the
                    // base path. Never import the host's schema into a slot.
                    config.app.base_path = path.parent().unwrap().to_owned();
                    SqliteOptions::new().filename(path)
                }
                None => SqliteOptions::new().in_memory(true),
            };
            let mut connection = ConnectionConfig::sqlite(options);
            connection.max_connections = 1;
            connection.idle_timeout = None;
            connection.max_lifetime = None;
            config.database = Database::default();
            config.database.connections.clear();
            config.database.default = name.into();
            config.database.add_connection(name, connection);
        })
        .try_create()?;
    app.boot().await?;
    let manager = app.resolve::<DatabaseManager>().await;
    let query = check.clone();
    manager.before_executing(move |_| {
        // A cloned router or connection may outlive its test world.
        let _keep_directory_alive = &pool;
        Ok(query()?)
    });
    manager.before_starting_transaction(move |_, _| Ok(check()?));
    if pooled {
        // Laravel's own slot lease, rollback transaction and nested savepoints.
        // Only this role's explicit migration set may build the slot.
        app.scope(async || {
            laravel_migrations::db::migrations::refresh::refresh(
                &manager,
                files,
                &Default::default(),
                None,
            )
            .await
        })
        .await?;
        return Ok(app);
    }
    let connection = manager.connection(name)?;
    // The facade migrate command also discovers package and application migrations.
    // Use the same explicit-set runner as tenant maintenance instead.
    app.scope(async || {
        Migrator {
            connection,
            migrations: files,
        }
        .migrate(|_| {})
        .await
    })
    .await?;
    Ok(app)
}
