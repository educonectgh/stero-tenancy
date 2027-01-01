//! Isolated Laravel applications for tests. Enable the testing feature in dev-dependencies.
use crate::{
    Authority, ScopeError, TenantId, TenantSnapshot,
    database::maintenance::{Operation, TenantMigrations},
    run_central, run_tenant,
};
use laravel::{
    Application, Result,
    config::{
        Env,
        database::{ConnectionConfig, Database, SqliteOptions},
    },
    crypt::{Cipher, Encrypter},
    db::{DatabaseManager, Migrations},
    foundation::ApplicationBuilder,
};
use laravel_migrations::db::migrations::Migrator;
use std::{collections::HashMap, sync::Arc};

type Configure = Arc<dyn Fn() -> ApplicationBuilder + Send + Sync>;

/// A disposable test world. Only explicitly supplied migrations run. The builder
/// should register test-safe providers and routes without reading external secrets.
pub struct TenancyTest {
    configure: Configure,
    central_files: Migrations,
    tenant_files: Migrations,
    authority: Authority,
    central: Application,
    tenants: HashMap<TenantId, Application>,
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
        Self::build(Arc::new(configure), central, tenants).await
    }

    async fn build(
        configure: Configure,
        central_files: Migrations,
        tenant_files: Migrations,
    ) -> Result<Self> {
        let authority = Authority::new();
        let verifier = authority.verifier();
        let central = run_central(
            authority.grant_central()?,
            application(&configure, "central", &central_files, move || {
                verifier.require_central()
            }),
        )
        .await??;
        Ok(Self {
            configure,
            central_files,
            tenant_files,
            authority,
            central,
            tenants: HashMap::new(),
        })
    }

    /// Replace all databases and invalidate handles from before the refresh.
    pub async fn refresh(&mut self) -> Result<()> {
        *self = Self::build(
            self.configure.clone(),
            self.central_files.clone(),
            self.tenant_files.clone(),
        )
        .await?;
        Ok(())
    }

    /// Create a fresh tenant with a generated string key.
    pub async fn create_tenant(&mut self) -> Result<TenantSnapshot> {
        let mut index = self.tenants.len();
        loop {
            index += 1;
            let id = format!("tenant-{index}").parse()?;
            if !self.tenants.contains_key(&id) {
                return self.create_tenant_as(id).await;
            }
        }
    }

    /// Use the ID of a model created by an application factory, or a fixture ID.
    pub async fn create_tenant_as(&mut self, id: TenantId) -> Result<TenantSnapshot> {
        self.authority.activate(&id)?;
        // A cancelled or failed migration must leave the ID available for retry.
        let mut pending = Pending {
            authority: &self.authority,
            id: Some(id.clone()),
        };
        let owner = self.authority.verifier().snapshot_tenant(&id)?;
        let guard = owner.clone();
        let app = run_tenant(
            self.authority.grant_tenant(owner.clone())?,
            application(&self.configure, "tenant", &self.tenant_files, move || {
                guard.require_current()
            }),
        )
        .await??;
        self.tenants.insert(id, app);
        pending.id = None;
        Ok(owner)
    }

    /// Look up an existing fixture. Unknown IDs never create a database.
    pub fn tenant(&self, id: &TenantId) -> Result<TenantSnapshot> {
        Ok(self.authority.verifier().snapshot_tenant(id)?)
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
            .get(tenant.tenant_id())
            .ok_or(ScopeError::Missing)?;
        run_tenant(grant, app.scope(async || work(app).await)).await?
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
    check: impl Fn() -> std::result::Result<(), ScopeError> + Clone + Send + Sync + 'static,
) -> Result<Application> {
    // Laravel's for_testing reads .env. Replace the entire environment and
    // connection map, including any connections added by host configuration.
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
            let mut connection = ConnectionConfig::sqlite(SqliteOptions::new().in_memory(true));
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
    manager.before_executing(move |_| Ok(query()?));
    manager.before_starting_transaction(move |_, _| Ok(check()?));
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
