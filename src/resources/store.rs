use super::*;
#[cfg(feature = "sqlite")]
use laravel::db::Connection;
#[cfg(feature = "sqlite")]
use std::path::Path;
use std::sync::Mutex;

/// A bounded namespace per tenant and resource class. No general-purpose
/// database or Redis command handle escapes to a consumer.
#[derive(Clone)]
pub struct Store {
    registry: RegistryHandle,
    backend: Arc<Backend>,
    prefix: String,
    owner: Option<TenantId>,
}
enum Backend {
    Memory(Mutex<HashMap<String, String>>),
    #[cfg(feature = "sqlite")]
    Sqlite(Connection),
    #[cfg(feature = "redis")]
    Redis(laravel::redis::Connection),
}

const MAX_BYTES: usize = 1024 * 1024;

impl Store {
    fn new(
        registry: RegistryHandle,
        name: &str,
        driver: &str,
        backend: Backend,
        owner: Option<TenantId>,
    ) -> laravel::Result<Self> {
        registry.verifier()?.require_central()?;
        label(name)?;
        let prefix = format!("tenancy:v1:{}:{driver}:{name}", registry.store_id());
        Ok(Self {
            registry,
            backend: Arc::new(backend),
            prefix,
            owner,
        })
    }
    #[cfg(feature = "sqlite")]
    pub fn memory(registry: Arc<SqliteRegistry>, name: &str) -> laravel::Result<Self> {
        Self::bound_memory(RegistryHandle::Legacy(registry), name)
    }
    pub(crate) fn bound_memory(registry: RegistryHandle, name: &str) -> laravel::Result<Self> {
        Self::new(
            registry,
            name,
            "memory",
            Backend::Memory(Mutex::default()),
            None,
        )
    }

    /// Point at an existing dedicated SQLite file. The initial installation
    /// pins registry, name and placement, including any physical tenant owner.
    #[cfg(feature = "sqlite")]
    pub async fn sqlite(
        registry: Arc<SqliteRegistry>,
        name: &str,
        path: &Path,
        owner: Option<TenantId>,
    ) -> laravel::Result<Self> {
        Self::bound_sqlite(RegistryHandle::Legacy(registry), name, path, owner).await
    }
    #[cfg(feature = "sqlite")]
    pub(crate) async fn bound_sqlite(
        registry: RegistryHandle,
        name: &str,
        path: &Path,
        owner: Option<TenantId>,
    ) -> laravel::Result<Self> {
        registry.verifier()?.require_central()?;
        label(name)?;
        let conn = crate::persistent_registry::private_connection(path)?;
        let binding = format!(
            "{}:{name}:{}",
            registry.store_id(),
            owner
                .as_ref()
                .map(|id| hex(&id.canonical_bytes()))
                .unwrap_or_default()
        );
        super::bind_file(&conn, &binding, async |tx| {
            tx.query("CREATE TABLE tenancy_resources (k TEXT PRIMARY KEY, v TEXT NOT NULL)")
                .statement()
                .await?;
            Ok(())
        })
        .await?;
        Self::new(registry, name, "sqlite", Backend::Sqlite(conn), owner)
    }

    #[cfg(feature = "redis")]
    #[cfg(feature = "sqlite")]
    pub fn redis(
        registry: Arc<SqliteRegistry>,
        manager: &laravel::redis::RedisManager,
        connection: &str,
    ) -> laravel::Result<Self> {
        Self::bound_redis(RegistryHandle::Legacy(registry), manager, connection)
    }
    #[cfg(feature = "redis")]
    pub(crate) fn bound_redis(
        registry: RegistryHandle,
        manager: &laravel::redis::RedisManager,
        connection: &str,
    ) -> laravel::Result<Self> {
        label(connection)?;
        Self::new(
            registry,
            connection,
            "redis",
            Backend::Redis(manager.connection(connection)?),
            None,
        )
    }

    async fn load(&self, key: &str) -> laravel::Result<Option<String>> {
        let value = match &*self.backend {
            Backend::Memory(map) => map.lock().map_err(|_| denied())?.get(key).cloned(),
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(conn) => {
                conn.query("SELECT v FROM tenancy_resources WHERE k=?")
                    .bind(key)
                    .scalar::<String>()
                    .await?
            }
            #[cfg(feature = "redis")]
            Backend::Redis(conn) => conn.command::<Option<String>>("GET").arg(key).await?,
        };
        if value.as_ref().is_some_and(|s| s.len() > MAX_BYTES) {
            return Err(denied());
        }
        Ok(value)
    }

    async fn swap(&self, key: &str, previous: Option<&str>, next: &str) -> laravel::Result<bool> {
        match &*self.backend {
            Backend::Memory(map) => {
                let mut map = map.lock().map_err(|_| denied())?;
                if map.get(key).map(String::as_str) != previous {
                    return Ok(false);
                }
                map.insert(key.to_owned(), next.to_owned());
                Ok(true)
            }
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(conn) => {
                let changed = match previous {
                    None => {
                        conn.query("INSERT OR IGNORE INTO tenancy_resources(k,v) VALUES (?,?)")
                            .bind(key)
                            .bind(next)
                            .statement()
                            .await?
                    }
                    Some(old) => {
                        conn.query("UPDATE tenancy_resources SET v=? WHERE k=? AND v=?")
                            .bind(next)
                            .bind(key)
                            .bind(old)
                            .statement()
                            .await?
                    }
                };
                Ok(changed.rows_affected() == 1)
            }
            #[cfg(feature = "redis")]
            Backend::Redis(conn) => {
                // One declared key. No caller-provided commands, globs or scripts.
                const CAS: &str = "
                    local v = redis.call('GET', KEYS[1])
                    if (not v and ARGV[1] == '') or v == ARGV[1] then
                        redis.call('SET', KEYS[1], ARGV[2])
                        return 1
                    end
                    return 0";
                Ok(conn
                    .eval::<i64>(CAS)
                    .key(key)
                    .arg(previous.unwrap_or(""))
                    .arg(next)
                    .await?
                    == 1)
            }
        }
    }

    pub(super) async fn read<T, S: Default + serde::de::DeserializeOwned>(
        &self,
        class: &str,
        read: impl FnOnce(S) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        scoped(self.registry(), async |rev| {
            if self.owner.as_ref().is_some_and(|id| id != rev.tenant_id()) {
                return Err(denied());
            }
            let key = self.tenant_key(class, rev);
            let state = match self.load(&key).await? {
                Some(value) => serde_json::from_str(&value).map_err(|_| denied())?,
                None => S::default(),
            };
            read(state)
        })
        .await
    }

    fn tenant_key(&self, class: &str, rev: &RegistryRevision) -> String {
        format!(
            "{}:{class}:{}:{}",
            self.prefix,
            hex(&rev.tenant_id().canonical_bytes()),
            rev.number()
        )
    }

    pub(super) async fn update<T, S: Default + Serialize + serde::de::DeserializeOwned>(
        &self,
        class: &str,
        central: bool,
        apply: impl Fn(&mut S) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        let edit = async |key: String| {
            for attempt in 0..32 {
                let prepared = async {
                    let old = self.load(&key).await?;
                    let mut state: S = match old.as_deref() {
                        Some(value) => serde_json::from_str(value).map_err(|_| denied())?,
                        None => S::default(),
                    };
                    let output = apply(&mut state)?;
                    let new = serde_json::to_string(&state)?;
                    if new.len() > MAX_BYTES {
                        return Err(denied());
                    }
                    Ok((old, new, output))
                }
                .await;
                let (old, new, output) = match prepared {
                    Ok(prepared) => prepared,
                    Err(error) => return Ok(Err(error)),
                };
                // A failed write response can leave the outcome unknown.
                if old.as_deref() == Some(&new) || self.swap(&key, old.as_deref(), &new).await? {
                    return Ok(Ok(output));
                }
                if attempt == 31 {
                    break;
                }
                // Competing writers otherwise reload the same value and collide again.
                let window = 1_u32 << attempt.min(5);
                let jitter = getrandom::u32().unwrap_or(0) % window;
                tokio::time::sleep(Duration::from_millis(u64::from(1 + jitter))).await;
            }
            Ok(Err(denied()))
        };
        if central {
            if self.owner.is_some() {
                return Err(denied());
            }
            let key = format!("{}:{class}:central", self.prefix);
            return crate::scope::within_central(self.registry.verifier()?, edit(key)).await??;
        }
        scoped_operation(&self.registry, async |rev| {
            if self.owner.as_ref().is_some_and(|id| id != rev.tenant_id()) {
                return Ok(Err(denied()));
            }
            edit(self.tenant_key(class, rev)).await
        })
        .await
    }
    pub(super) fn registry(&self) -> &RegistryHandle {
        &self.registry
    }
    pub(super) fn binding(&self) -> &str {
        &self.prefix
    }
}
