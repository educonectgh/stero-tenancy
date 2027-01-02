use super::*;
use std::{path::PathBuf, sync::Weak};
use tempfile::TempDir;

/// One suite per application and pair of migration sets. Share it through a
/// static LazyLock in a test binary. Each test borrows independent SQLite slots.
pub struct RefreshTenancy {
    configure: Configure,
    central: Migrations,
    tenants: Migrations,
    pool: Arc<Pool>,
}

impl RefreshTenancy {
    pub fn new(
        configure: impl Fn() -> ApplicationBuilder + Send + Sync + 'static,
        central: Migrations,
        tenants: Migrations,
    ) -> Result<Self> {
        TenantMigrations::Laravel(tenants.clone()).validate(Operation::Migrate, false)?;
        central.validate().map_err(std::io::Error::other)?;
        Ok(Self {
            configure: Arc::new(configure),
            central,
            tenants,
            pool: Pool::new()?,
        })
    }

    /// Start with clean transactions and a new issuer, sessions and services.
    pub async fn test(&self) -> Result<TenancyTest> {
        TenancyTest::build(
            self.configure.clone(),
            self.central.clone(),
            self.tenants.clone(),
            Some(self.pool.clone()),
        )
        .await
    }
}

pub(super) struct Pool {
    root: TempDir,
    ids: Mutex<HashMap<TenantId, usize>>,
    process: u32,
}

// Static suites have no Rust destructor. Scoped suites still release their
// directory normally when the last application drops.
static SUITES: Mutex<Vec<Weak<Pool>>> = Mutex::new(Vec::new());

extern "C" fn cleanup() {
    if let Ok(suites) = SUITES.try_lock() {
        for pool in suites.iter().filter_map(Weak::upgrade) {
            if pool.process == std::process::id() {
                let _ = std::fs::remove_dir_all(pool.root.path());
            }
        }
    }
}

impl Pool {
    fn new() -> Result<Arc<Self>> {
        let pool = Arc::new(Self {
            root: tempfile::Builder::new()
                .prefix("stero-tenancy-")
                .tempdir()?,
            ids: Mutex::default(),
            process: std::process::id(),
        });
        let mut suites = SUITES.lock().map_err(|_| ScopeError::Unavailable)?;
        if suites.is_empty() {
            // SAFETY: cleanup has the required C ABI, takes no arguments,
            // and accesses only process-lifetime state without blocking.
            if unsafe { libc::atexit(cleanup) } != 0 {
                return Err(std::io::Error::other("cannot register test directory cleanup").into());
            }
        }
        suites.retain(|suite| suite.strong_count() != 0);
        suites.push(Arc::downgrade(&pool));
        Ok(pool)
    }

    pub(super) fn central(&self) -> PathBuf {
        self.root.path().join("central.sqlite")
    }

    pub(super) fn tenant(&self, id: &TenantId) -> Result<PathBuf> {
        // Migration data can depend on the typed tenant. Never use its text
        // as a filename or share a baseline with another identity.
        let mut ids = self.ids.lock().map_err(|_| ScopeError::Unavailable)?;
        let index = ids.len();
        let number = ids.entry(id.clone()).or_insert(index);
        Ok(self.root.path().join(format!("tenant-{number}.sqlite")))
    }
}
